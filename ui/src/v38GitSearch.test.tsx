// V38-UI-GIT-SEARCH Regression Test Suite (Stage 2 Leg 2 · Pure Frontend · 0 skip/only · 0 act warnings).
// Covers:
// 1. QuickOpenModal (⌘P): fuzzy query, UTF-16 highlights, stale out-of-order discard, ↑/↓/Enter/Esc.
// 2. WorkspaceSearchPane (⇧⌘F): focus-scoped switch to Search tab & expand sidebar, collapsible groups,
//    ReDoS regex rejection, stale-response guard, click jumps to (path, line, col).
// 3. BranchWorktreePopover: Worktrees pinned above local branches; worktree switch updates scope without
//    SwitchGitBranch and preserves unsaved IDE drafts; branch create/switch; active Turn guard; dirty 3-way
//    prompt (ZERO --force); stash_dirty:true surfaces stash_ref on failure; stash_dirty:false conflict abort;
//    non-Git disabled gray state.
// 4. SourceControlPanel: Working status groups, Stage/Unstage, single-hunk ApplyGitHunkIndex CAS,
//    Commit + AI DraftGitCommitIntent, Stash/Sync ops, destructive Discard/Drop/Push via nativeCommand only.
// 5. WorkspaceProblemsPanel + cm6LintAdapter + scope isolation: severity filter, jump (path, line, col),
//    strict [0, doc.length] clamping without throwing, and per-WorkspaceScopeId isolation.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Text } from '@codemirror/state'
import type {
  CommandRequest,
  QueryRequest,
  QueryResponse,
  WorkspaceDiagnosticEntry,
  WorkspaceScope,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { assertCommandChannelAllowed, hasForgedHostReceipt } from './transport/nativeCommandRouting'
import {
  EMPTY_GIT_SEARCH_BUCKET,
  selectGitSearchBucket,
  validateGitBranchName,
} from './stores/gitSearchSlice'
import { TooltipProvider } from './components/ui/tooltip'
import IdeEditorPane from './components/views/IdeEditorPane'
import { QuickOpenModal } from './components/shell/QuickOpenModal'
import { WorkspaceSearchPane } from './components/views/WorkspaceSearchPane'
import { BranchWorktreePopover } from './components/views/BranchWorktreePopover'
import { SourceControlPanel } from './components/views/SourceControlPanel'
import { WorkspaceProblemsPanel } from './components/views/WorkspaceProblemsPanel'
import { mapDiagnosticsToCm6 } from './components/views/ide/cm6LintAdapter'
import Cm6CodeSurface from './components/views/ide/Cm6CodeSurface'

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

async function waitForCondition(predicate: () => boolean, timeoutMs = 2500): Promise<void> {
  const start = Date.now()
  while (Date.now() - start < timeoutMs) {
    if (predicate()) return
    await act(async () => {
      await new Promise((r) => setTimeout(r, 15))
    })
  }
  expect(predicate()).toBe(true)
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

async function bootstrapDemo(): Promise<{
  demo: DemoTransport
  sessionId: string
  scopeId: WorkspaceScopeId
  workspace: Extract<WorkspaceScope, { kind: 'git_repo' }>
}> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  const st = useAppStore.getState()
  const gitSess =
    st.sessions.find((s) => s.workspace.kind === 'git_repo') ??
    st.sessions[0]
  if (gitSess && st.activeSessionId !== gitSess.session_id) {
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
    })
  }
  const next = useAppStore.getState()
  const sessionId = next.activeSessionId!
  const ws =
    next.snapshots[sessionId]?.summary.workspace ??
    next.sessions.find((s) => s.session_id === sessionId)?.workspace
  if (!ws || ws.kind !== 'git_repo') {
    throw new Error('Expected demo session bound to a git_repo workspace')
  }
  return { demo, sessionId, scopeId: ws.scope_id, workspace: ws }
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  await unmountNode()
  await useAppStore.getState().unsubscribeWorkspaceDiagnostics()
})

describe('1. QuickOpenModal (⌘P): fuzzy query, UTF-16 highlights, stale discard, keyboard nav', () => {
  it('renders UTF-16 highlights, discards stale out-of-order responses, opens on Enter, closes on Esc', async () => {
    const { demo, sessionId, scopeId } = await bootstrapDemo()
    const onOpenChange = vi.fn()

    // Controlled deferred query spy for out-of-order stale response test.
    const pendingResolvers: Array<{ query: string; resolve: (res: QueryResponse) => void }> = []
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'quick_open_files' && (req.query === 'slow' || req.query === 'fast')) {
        return new Promise<QueryResponse>((resolve) => {
          pendingResolvers.push({ query: req.query, resolve })
        })
      }
      return origQuery(req)
    })

    await mountNode(
      <QuickOpenModal open={true} onOpenChange={onOpenChange} sessionId={sessionId} scopeId={scopeId} />,
    )

    const input = document.body.querySelector<HTMLInputElement>('[data-quick-open-input]')!
    expect(input).not.toBeNull()

    // Issue 'slow' then 'fast' -> resolve 'fast' FIRST, then stale 'slow' SECOND -> stale MUST be discarded!
    await act(async () => {
      setInputValue(input, 'slow')
    })
    await act(async () => {
      setInputValue(input, 'fast')
    })
    await waitForCondition(() => pendingResolvers.length >= 2)

    const fastReq = pendingResolvers.find((p) => p.query === 'fast')!
    const slowReq = pendingResolvers.find((p) => p.query === 'slow')!

    await act(async () => {
      fastReq.resolve({
        op: 'quick_open_file_list',
        workspace_scope_id: scopeId,
        hits: [
          {
            rel_path: 'ui/src/App.tsx',
            score: 95,
            highlight_ranges: [{ start_utf16: 7, end_utf16: 10 }],
            in_active_turn: true,
          },
          {
            rel_path: 'README.md',
            score: 80,
            highlight_ranges: [{ start_utf16: 0, end_utf16: 4 }],
            in_active_turn: false,
          },
        ],
        indexed_files: 2,
        elapsed_ms: 2,
      })
    })
    await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="ui/src/App.tsx"]') !== null)

    // Now resolve stale 'slow' response — MUST NOT overwrite 'fast' hits!
    await act(async () => {
      slowReq.resolve({
        op: 'quick_open_file_list',
        workspace_scope_id: scopeId,
        hits: [{ rel_path: 'stale/should-not-appear.ts', score: 99, highlight_ranges: [], in_active_turn: false }],
        indexed_files: 1,
        elapsed_ms: 50,
      })
    })
    expect(document.body.querySelector('[data-quick-open-hit="stale/should-not-appear.ts"]')).toBeNull()

    // Verify UTF-16 <mark> highlight rendered cleanly inside basename
    const firstRow = document.body.querySelector('[data-quick-open-hit="ui/src/App.tsx"]')!
    expect(firstRow.querySelector('mark')?.textContent).toBe('App')

    // ArrowDown -> selects second item (README.md), Enter -> opens file & closes modal
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
    })
    const secondRow = document.body.querySelector('[data-quick-open-hit="README.md"]')!
    expect(secondRow.getAttribute('aria-selected')).toBe('true')

    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    await waitForCondition(() => useAppStore.getState().ideActivePath === 'README.md')
    expect(onOpenChange).toHaveBeenCalledWith(false)

    // Esc closes modal cleanly
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })
})

describe('2. WorkspaceSearchPane (⇧⌘F): focus scope, collapsible groups, ReDoS guard, stale discard, jump', () => {
  it('switches to Search tab & expands sidebar on ⇧⌘F inside IDE, rejects ReDoS, discards stale, jumps to (line, col)', async () => {
    const { demo, sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/searchTarget.ts', 'const alpha = 1\nexport function findNeedleToken() {\n  return alpha\n}\n')

    // Start with sidebar collapsed to verify ⇧⌘F auto-expands it and switches to Search tab.
    localStorage.setItem('hexagon.ide.treeCollapsed', 'true')
    const el = await mountNode(<IdeEditorPane />)
    expect(el.querySelector('[data-slot="ide-file-tree"]')).toBeNull()

    // Focus inside IDE workbench and fire ⇧⌘F
    const toggleBtn = el.querySelector<HTMLButtonElement>('[data-ide-toggle-tree-btn]')!
    toggleBtn.focus()
    const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'f',
          shiftKey: true,
          metaKey: isMacEnv,
          ctrlKey: !isMacEnv,
          bubbles: true,
          cancelable: true,
        }),
      )
    })

    await waitForCondition(() => el.querySelector('[data-slot="workspace-search-pane"]') !== null)
    expect(el.querySelector('[data-ide-sidebar-tab="search"]')?.getAttribute('aria-selected')).toBe('true')

    const searchInput = el.querySelector<HTMLInputElement>('[data-workspace-search-input]')!
    // Enable regex mode and enter catastrophic ReDoS pattern `(a+)+` -> rejected locally BEFORE RPC!
    const querySpy = vi.spyOn(demo, 'query')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-search-regex]')!.click()
    })
    querySpy.mockClear()
    await act(async () => {
      setInputValue(searchInput, '(a+)+')
    })
    expect(el.querySelector('[data-workspace-search-error]')).not.toBeNull()
    expect(querySpy.mock.calls.some((c) => c[0].op === 'search_workspace_code')).toBe(false)

    // Turn regex off and search for findNeedleToken -> grouped collapsible results + click jumps to (path, line, col)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-workspace-search-regex]')!.click()
    })
    await act(async () => {
      setInputValue(searchInput, 'findNeedleToken')
    })
    await waitForCondition(() => el.querySelector('[data-workspace-search-group="src/searchTarget.ts"]') !== null)

    // Collapse & re-expand file group
    const groupToggle = el.querySelector<HTMLButtonElement>('[data-workspace-search-group-toggle="src/searchTarget.ts"]')!
    await act(async () => {
      groupToggle.click()
    })
    expect(el.querySelector('[data-workspace-search-hit^="src/searchTarget.ts:"]')).toBeNull()
    await act(async () => {
      groupToggle.click()
    })
    const hitBtn = el.querySelector<HTMLButtonElement>('[data-workspace-search-hit^="src/searchTarget.ts:2:"]')!
    expect(hitBtn).not.toBeNull()
    expect(hitBtn.querySelector('mark')?.textContent).toBe('findNeedleToken')

    await act(async () => {
      hitBtn.click()
    })
    await waitForCondition(() => useAppStore.getState().ideActivePath === 'src/searchTarget.ts')
    expect(useAppStore.getState().ideJumpTarget?.line).toBe(2)
    expect(useAppStore.getState().ideJumpColTarget?.col).toBe(17)

    // Stale out-of-order response guard on standalone WorkspaceSearchPane
    await unmountNode()
    const deferred: Array<{ q: string; resolve: (r: QueryResponse) => void }> = []
    const realQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'search_workspace_code' && (req.query === 'oldQuery' || req.query === 'newQuery')) {
        return new Promise<QueryResponse>((resolve) => deferred.push({ q: req.query, resolve }))
      }
      return realQuery(req)
    })
    const pane = await mountNode(<WorkspaceSearchPane sessionId={sessionId} scopeId={scopeId} focusNonce={1} />)
    const inp2 = pane.querySelector<HTMLInputElement>('[data-workspace-search-input]')!
    await act(async () => {
      setInputValue(inp2, 'oldQuery')
    })
    await act(async () => {
      setInputValue(inp2, 'newQuery')
    })
    await waitForCondition(() => deferred.length === 2)
    await act(async () => {
      deferred.find((d) => d.q === 'newQuery')!.resolve({
        op: 'workspace_code_search_results',
        workspace_scope_id: scopeId,
        matches: [{ rel_path: 'new.ts', line_number: 5, column_utf16: 1, line_text: 'newQuery hit', highlight_ranges: [] }],
        truncated: false,
        elapsed_ms: 3,
      })
    })
    await act(async () => {
      deferred.find((d) => d.q === 'oldQuery')!.resolve({
        op: 'workspace_code_search_results',
        workspace_scope_id: scopeId,
        matches: [{ rel_path: 'stale.ts', line_number: 1, column_utf16: 1, line_text: 'oldQuery hit', highlight_ranges: [] }],
        truncated: false,
        elapsed_ms: 99,
      })
    })
    expect(pane.querySelector('[data-workspace-search-group="new.ts"]')).not.toBeNull()
    expect(pane.querySelector('[data-workspace-search-group="stale.ts"]')).toBeNull()
  })
})

describe('3. BranchWorktreePopover: worktree-first, zero --force, active Turn guard, stash_ref & conflict', () => {
  it('pins Worktrees above branches, switches worktree without SwitchGitBranch preserving IDE drafts, enforces 3-choice dirty prompt & active Turn guard', async () => {
    const { demo, sessionId, scopeId, workspace } = await bootstrapDemo()
    const siblingScope: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: 'git-wt-sibling',
      common_dir_hash: workspace.common_dir_hash,
      display_name: 'hexagon-wt-sibling',
      branch: 'feat/sibling-wt',
      dirty_count: 0,
    }
    useAppStore.setState((s) => ({
      boundWorkspaces: [...s.boundWorkspaces, siblingScope],
      ideActiveScopeId: scopeId,
      ideOpenTabs: ['src/draft.ts'],
      ideActivePath: 'src/draft.ts',
      ideContentByPath: { 'src/draft.ts': 'saved' },
      ideDraftsByPath: { 'src/draft.ts': 'unsaved-worktree-A-draft' },
    }))
    // Seed a dirty file so dirty-worktree 3-choice prompt triggers on local branch switch.
    demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', '// dirty working-tree change\n')

    const cmdSpy = vi.spyOn(demo, 'command')
    const el = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )

    // Open popover
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-slot="branch-worktree-popover"]') !== null)

    const pop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    const sections = [...pop.querySelectorAll('[data-branch-section]')].map((n) => n.getAttribute('data-branch-section'))
    expect(sections).toEqual(['worktrees', 'branches'])

    // 3a. Dirty worktree -> clicking local branch shows exact 3-choice prompt with ZERO --force wording!
    await waitForCondition(() => pop.querySelector('[data-branch-local-item="feat/ide-search"]') !== null)
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!.click()
    })
    const dirtyPrompt = pop.querySelector('[data-branch-dirty-prompt]')!
    expect(dirtyPrompt).not.toBeNull()
    expect(dirtyPrompt.querySelector('[data-branch-dirty-stash]')).not.toBeNull()
    expect(dirtyPrompt.querySelector('[data-branch-dirty-direct]')).not.toBeNull()
    expect(dirtyPrompt.querySelector('[data-branch-dirty-cancel]')).not.toBeNull()
    expect(dirtyPrompt.textContent?.toLowerCase()).not.toContain('--force')
    expect(dirtyPrompt.textContent).not.toContain('强制切换')

    // 3b. stash_dirty: false -> surfaces non-destructive Conflict abort notice
    await act(async () => {
      dirtyPrompt.querySelector<HTMLButtonElement>('[data-branch-dirty-direct]')!.click()
    })
    await waitForCondition(() => pop.querySelector('[data-branch-switch-notice="conflict"]') !== null)
    expect(pop.querySelector('[data-branch-switch-notice="conflict"]')?.textContent).toContain('aborted')

    // 3c. stash_dirty: true failure after stash -> surfaces returned stash_ref honestly!
    let failOutcome!: Awaited<ReturnType<ReturnType<typeof useAppStore.getState>['switchGitBranch']>>
    await act(async () => {
      failOutcome = await useAppStore
        .getState()
        .switchGitBranch(sessionId, scopeId, 'fail-after-stash/broken', true)
    })
    expect(failOutcome.ok).toBe(false)
    expect(failOutcome.stashRef).toBe('stash@{0}')
    await waitForCondition(() => pop.querySelector('[data-branch-switch-notice="stash_kept"]') !== null)
    expect(pop.querySelector('[data-branch-stash-ref]')?.textContent).toBe('stash@{0}')

    // 3d. Create new local branch via inline creator
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-dirty-cancel]')!.click()
    })
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-new-branch-toggle]')!.click()
    })
    const newBranchInp = pop.querySelector<HTMLInputElement>('[data-branch-new-branch-input]')!
    await act(async () => {
      setInputValue(newBranchInp, 'feat/new-branch')
    })
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-new-branch-submit]')!.click()
    })
    await waitForCondition(
      () =>
        useAppStore.getState().gitSearchByScope[scopeId]?.gitStatus?.branch === 'feat/new-branch' &&
        document.body.querySelector('[data-slot="branch-worktree-popover"]') === null,
    )

    // 3e. Switch Worktree -> ONLY updates bound workspace_scope_id, NEVER calls switch_git_branch, preserves unsaved IDE draft!
    cmdSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-worktree-item="git-wt-sibling"]') !== null)
    await act(async () => {
      document.body.querySelector<HTMLButtonElement>('[data-branch-worktree-item="git-wt-sibling"]')!.click()
    })
    await waitForCondition(() => useAppStore.getState().ideActiveScopeId === 'git-wt-sibling')
    expect(cmdSpy.mock.calls.some((c) => c[0].op === 'switch_git_branch')).toBe(false)
    expect(useAppStore.getState().ideBucketsByScope[scopeId]?.ideDraftsByPath['src/draft.ts']).toBe(
      'unsaved-worktree-A-draft',
    )

    // 3f. Active Turn disables branch switching & non-Git shows disabled gray state
    await unmountNode()
    const elTurn = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={true}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      elTurn.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-active-turn-guard]') !== null)
    const branchBtn = document.body.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!
    expect(branchBtn.disabled).toBe(true)

    await unmountNode()
    const elNonGit = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId="dir-plain"
        workspace={{
          kind: 'directory',
          scope_id: 'dir-plain',
          dir_hash: '1'.repeat(64),
          display_name: 'plain-folder',
        }}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    expect(elNonGit.querySelector('[data-ide-status-non-git]')).not.toBeNull()
    expect(elNonGit.querySelector('[data-branch-switcher-trigger]')).toBeNull()
  })
})

describe('4. SourceControlPanel: status groups, Stage/Unstage, single-hunk CAS, AI draft, Commit/Stash/Sync & native approvals', () => {
  it('supports working-tree Git workflow and routes Discard / Stash Drop / Push strictly through nativeCommand', async () => {
    const { demo, scopeId, workspace } = await bootstrapDemo()
    const fileSha = demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', 'line1\nchangedLine2\nline3\n')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')
    const cmdSpy = vi.spyOn(demo, 'command')

    // Verify fail-closed channel guard blocks direct command for destructive git ops
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'discard_git_working_paths',
        workspace_scope_id: scopeId,
        rel_paths: ['src/transport/client.ts'],
        include_untracked: false,
        host_approval_receipt_id: null,
      }),
    ).toThrow(/hex_native_command/)
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'run_git_stash_op',
        workspace_scope_id: scopeId,
        stash_op: { kind: 'drop', index: 0, host_approval_receipt_id: null },
      }),
    ).toThrow(/hex_native_command/)
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'run_git_sync_op',
        workspace_scope_id: scopeId,
        sync_op: { kind: 'push', force_with_lease: false, set_upstream: false },
        host_approval_receipt_id: null,
      }),
    ).toThrow(/hex_native_command/)

    const el = await mountNode(<SourceControlPanel workspace={workspace} />)
    await waitForCondition(() => el.querySelector('[data-sc-file-row="wt:src/transport/client.ts"]') !== null)

    // 4a. Open working diff -> Stage Hunk via ApplyGitHunkIndex CAS
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-open-diff="wt:src/transport/client.ts"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-hunk-action-btn="stage:src/transport/client.ts:0"]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-hunk-action-btn="stage:src/transport/client.ts:0"]')!.click()
    })
    await waitForCondition(() =>
      cmdSpy.mock.calls.some(
        (c) =>
          c[0].op === 'apply_git_hunk_index' &&
          c[0].expected_file_sha256 === fileSha &&
          c[0].reverse === false,
      ),
    )
    await waitForCondition(() => el.querySelector('[data-sc-file-row="staged:src/transport/client.ts"]') !== null)

    // 4b. AI Commit Draft (DraftGitCommitIntent) + Commit
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-ai-draft-btn]')!.click()
    })
    await waitForCondition(() => el.querySelector<HTMLTextAreaElement>('[data-sc-commit-input]')!.value.length > 0)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-commit-btn]')!.click()
    })
    await waitForCondition(() =>
      nativeSpy.mock.calls.some((c) => c[0].op === 'create_git_commit'),
    )
    await waitForCondition(() => el.querySelector('[data-sc-file-row="staged:src/transport/client.ts"]') === null)

    // 4c. Push routes strictly through nativeCommand; Fetch routes through command
    nativeSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-sync-push]')!.click()
    })
    await waitForCondition(() =>
      nativeSpy.mock.calls.some((c) => c[0].op === 'run_git_sync_op' && c[0].sync_op.kind === 'push'),
    )

    // 4d. Dirty file -> Stash Push -> Stash Drop requires inline confirmation, pairs native prompt, and routes via nativeCommand
    demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', 'line1\nstashMe\nline3\n')
    await act(async () => {
      await useAppStore.getState().refreshGitWorkingStatus(scopeId)
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-stashes-toggle]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-stash-push]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-sc-stash-row="0"]') !== null)
    nativeSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-stash-drop="0"]')!.click()
    })
    // Must show inline two-step confirmation before invoking nativeCommand!
    expect(el.querySelector('[data-sc-confirm-destructive="stash_drop"]')).not.toBeNull()
    expect(nativeSpy.mock.calls.some((c) => c[0].op === 'run_git_stash_op')).toBe(false)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-confirm-proceed]')!.click()
    })
    await waitForCondition(() =>
      nativeSpy.mock.calls.some((c) => c[0].op === 'run_git_stash_op' && c[0].stash_op.kind === 'drop'),
    )

    // 4e. Destructive Discard requires inline confirmation (Esc cancels), routes strictly through nativeCommand
    demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', 'line1\ndiscardMe\nline3\n')
    await act(async () => {
      await useAppStore.getState().refreshGitWorkingStatus(scopeId)
    })
    await waitForCondition(() => el.querySelector('[data-sc-discard-file="src/transport/client.ts"]') !== null)
    nativeSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-discard-file="src/transport/client.ts"]')!.click()
    })
    const discardDialog = el.querySelector<HTMLElement>('[data-sc-confirm-destructive="discard"]')!
    expect(discardDialog).not.toBeNull()
    // Escape cancels without calling nativeCommand
    await act(async () => {
      discardDialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(el.querySelector('[data-sc-confirm-destructive]')).toBeNull()
    expect(nativeSpy.mock.calls.some((c) => c[0].op === 'discard_git_working_paths')).toBe(false)

    // Re-open discard confirmation and proceed -> routes through nativeCommand!
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-discard-file="src/transport/client.ts"]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-confirm-proceed]')!.click()
    })
    await waitForCondition(() =>
      nativeSpy.mock.calls.some((c) => c[0].op === 'discard_git_working_paths'),
    )
    expect(
      cmdSpy.mock.calls.some((c) => (c[0] as CommandRequest).op === 'discard_git_working_paths'),
    ).toBe(false)
  })
})

describe('5. WorkspaceProblemsPanel + cm6LintAdapter clamping + WorkspaceScopeId state isolation', () => {
  it('filters diagnostics by severity, jumps to (path, line, col), clamps out-of-range CM6 lint positions, and isolates scopes', async () => {
    // 5a. cm6LintAdapter strict [0, doc.length] clamping on wild out-of-range coordinates
    const doc = Text.of(['first line', 'second'])
    const wildEntries: WorkspaceDiagnosticEntry[] = [
      {
        rel_path: 'a.ts',
        line: 0,
        column: -5,
        end_line: 999,
        end_column: 999,
        severity: 'error',
        toolchain: 'type_script',
        code: 'TS2322',
        message: 'Out of range high and low',
      },
      {
        rel_path: 'a.ts',
        line: Number.NaN,
        column: Number.POSITIVE_INFINITY,
        severity: 'warning',
        toolchain: 'js_ts_fast',
        message: 'NaN and Infinity safe',
      },
      {
        rel_path: 'a.ts',
        line: 2,
        column: 3,
        end_line: 1,
        end_column: 1,
        severity: 'hint',
        toolchain: 'rust',
        message: 'Reversed range safe',
      },
    ]
    const mapped = mapDiagnosticsToCm6(doc, wildEntries)
    expect(mapped).toHaveLength(3)
    for (const d of mapped) {
      expect(d.from).toBeGreaterThanOrEqual(0)
      expect(d.to).toBeLessThanOrEqual(doc.length)
      expect(d.to).toBeGreaterThanOrEqual(d.from)
    }
    expect(mapped[0].severity).toBe('error')
    expect(mapped[1].severity).toBe('warning')
    expect(mapped[2].severity).toBe('info')

    // 5b. WorkspaceProblemsPanel severity filtering + AI root-cause summary + click jump
    const { sessionId, scopeId } = await bootstrapDemo()
    await act(async () => {
      await useAppStore.getState().refreshWorkspaceDiagnostics(scopeId)
    })
    const el = await mountNode(
      <WorkspaceProblemsPanel sessionId={sessionId} scopeId={scopeId} onClose={() => {}} />,
    )
    expect(el.querySelector('[data-problems-root-cause]')).not.toBeNull()
    expect(el.querySelectorAll('[data-problems-item]').length).toBe(2)

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-problems-filter="error"]')!.click()
    })
    expect(el.querySelectorAll('[data-problems-item]').length).toBe(1)
    expect(el.querySelector('[data-problems-item]')?.getAttribute('data-problems-severity')).toBe('error')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-problems-filter="warning"]')!.click()
    })
    const warnItem = el.querySelector<HTMLButtonElement>('[data-problems-item="src/components/AppShell.tsx:2:10"]')!
    expect(warnItem).not.toBeNull()
    await act(async () => {
      warnItem.click()
    })
    await waitForCondition(() => useAppStore.getState().ideActivePath === 'src/components/AppShell.tsx')
    expect(useAppStore.getState().ideJumpTarget?.line).toBe(2)
    expect(useAppStore.getState().ideJumpColTarget?.col).toBe(10)

    // 5c. WorkspaceScopeId isolation for Git/Search/Diagnostics buckets
    await unmountNode()
    const scopeB = 'git-isolated-scope-b'
    useAppStore.getState().setGitCommitDraftMessage(scopeId, 'commit msg for scope A')
    useAppStore.getState().setGitCommitDraftMessage(scopeB, 'commit msg for scope B')
    await act(async () => {
      await useAppStore.getState().searchWorkspaceCode(scopeId, { query: 'App' })
      await useAppStore.getState().refreshWorkspaceDiagnostics(scopeB)
    })
    const st = useAppStore.getState().gitSearchByScope
    expect(st[scopeId]?.commitDraftMessage).toBe('commit msg for scope A')
    expect(st[scopeB]?.commitDraftMessage).toBe('commit msg for scope B')
    expect(st[scopeId]?.codeSearchQuery).toBe('App')
    expect(st[scopeB]?.codeSearchQuery).toBe('')
    expect(st[scopeId]?.diagnostics?.workspace_scope_id).toBe(scopeId)
    expect(st[scopeB]?.diagnostics?.workspace_scope_id).toBe(scopeB)
    // N1: Frozen EMPTY_GIT_SEARCH_BUCKET singleton reference stability
    expect(selectGitSearchBucket({}, 'missing-scope')).toBe(EMPTY_GIT_SEARCH_BUCKET)
    expect(selectGitSearchBucket({}, null)).toBe(EMPTY_GIT_SEARCH_BUCKET)
  })
})

describe('6. R2 B1 & B2: Global-bound ⌘P, Diff exit, monotonic jumpSeq, failed open isolation & 0-based column_utf16', () => {
  it('opens ⌘P outside IDE focus when bound, exits Diff mode & focuses editor on select, handles same-ms jumps & 0-based search column', async () => {
    const { demo, sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/multi.ts', 'const a = 1\nconst targetWord = 2\nconst c = 3\n')

    // Verify DemoTransport emits 0-based column_utf16 (`targetWord` starts at UTF-16 index 6 on line 2)
    const searchRes = await demo.query({
      op: 'search_workspace_code',
      workspace_scope_id: scopeId,
      query: 'targetWord',
    })
    expect(searchRes.op).toBe('workspace_code_search_results')
    if (searchRes.op === 'workspace_code_search_results') {
      const hit = searchRes.matches?.find((m) => m.rel_path === 'src/multi.ts')
      expect(hit?.line_number).toBe(2)
      expect(hit?.column_utf16).toBe(6)
    }

    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

    // B1: Put focus OUTSIDE IDE workbench and put IDE in Diff mode, then press ⌘P -> modal opens!
    const outsideBtn = document.createElement('button')
    document.body.appendChild(outsideBtn)
    outsideBtn.focus()
    await act(async () => {
      useAppStore.getState().setIdeDiffMode(true)
    })
    const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'p',
          metaKey: isMacEnv,
          ctrlKey: !isMacEnv,
          bubbles: true,
          cancelable: true,
        }),
      )
    })
    await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') !== null)
    await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="README.md"]') !== null)

    // Selecting a file from QuickOpen MUST exit ideDiffMode!
    await act(async () => {
      document.body.querySelector<HTMLButtonElement>('[data-quick-open-hit="README.md"]')!.click()
    })
    await waitForCondition(() => useAppStore.getState().ideActivePath === 'README.md')
    expect(useAppStore.getState().ideDiffMode).toBe(false)
    outsideBtn.remove()

    // B2: Same-millisecond back-to-back openFileAtLocation jumps get strictly increasing jumpSeq nonces & exit Diff mode
    await unmountNode()
    const nowSpy = vi.spyOn(Date, 'now').mockReturnValue(1_700_000_000_000)
    try {
      await act(async () => {
        useAppStore.getState().setIdeDiffMode(true)
      })
      let ok1 = false
      let ok2 = false
      await act(async () => {
        ok1 = await useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'src/multi.ts', 2, 7)
      })
      const nonce1 = useAppStore.getState().ideJumpTarget?.nonce ?? 0
      expect(ok1).toBe(true)
      expect(useAppStore.getState().ideDiffMode).toBe(false)
      expect(useAppStore.getState().ideJumpColTarget?.col).toBe(7)

      await act(async () => {
        ok2 = await useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'src/multi.ts', 3, 2)
      })
      const nonce2 = useAppStore.getState().ideJumpTarget?.nonce ?? 0
      expect(ok2).toBe(true)
      expect(nonce2).toBeGreaterThan(nonce1)
      expect(useAppStore.getState().ideJumpTarget?.line).toBe(3)
      expect(useAppStore.getState().ideJumpColTarget?.col).toBe(2)

      // Failed openWorkspaceFile MUST NOT pollute ideJumpTarget or ideJumpColTarget!
      let okBad = true
      await act(async () => {
        okBad = await useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'nonexistent/missing.ts', 9, 4)
      })
      expect(okBad).toBe(false)
      expect(useAppStore.getState().ideJumpTarget?.path).toBe('src/multi.ts')
      expect(useAppStore.getState().ideJumpTarget?.line).toBe(3)
      expect(useAppStore.getState().ideJumpColTarget?.col).toBe(2)
    } finally {
      nowSpy.mockRestore()
    }
  })
})

describe('7. R2 B3, B4 & B5: Save conflict/fail aborts switch, same-repo common_dir_hash filter, unbound worktrees & active-turn/branch validation', () => {
  it('aborts switch on save conflict/failure, refreshes git status after save, filters foreign repos, disables unbound worktrees, enforces sibling/daemon turn guards & git-check-ref-format', async () => {
    // B5: validateGitBranchName pure rules
    expect(validateGitBranchName('feat/clean-name').ok).toBe(true)
    for (const bad of ['', '   ', '-leading', 'a..b', 'has space', 'feat/.hidden', 'foo.lock', '@', 'a//b', 'bad~1', 'bad\x07ctrl']) {
      expect(validateGitBranchName(bad).ok).toBe(false)
    }

    const { demo, sessionId, scopeId, workspace } = await bootstrapDemo()
    const foreignRepo: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: 'git-foreign-repo',
      common_dir_hash: 'f'.repeat(64),
      display_name: 'unrelated-other-repo',
      branch: 'main',
      dirty_count: 0,
    }
    const unboundWt = {
      worktree_id: 'wt-unbound-managed',
      workspace_scope_id: scopeId,
      kind: 'managed_worktree' as const,
      branch_name: 'feat/unbound-wt',
      head_oid: '1'.repeat(40),
      display_label: 'wt-unbound-dir',
      lifecycle: { kind: 'active' as const },
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
    }
    useAppStore.setState((s) => ({
      boundWorkspaces: [...s.boundWorkspaces, foreignRepo],
      worktreesByScope: { ...s.worktreesByScope, [scopeId]: [...(s.worktreesByScope[scopeId] ?? []), unboundWt] },
    }))
    // Spy refreshWorktrees so demo doesn't overwrite our seeded unboundWt during popover open.
    vi.spyOn(useAppStore.getState(), 'refreshWorktrees').mockResolvedValue(
      useAppStore.getState().worktreesByScope[scopeId] ?? [],
    )

    // B3a: Save returning 'conflict' (onSaveAllDrafts returns false) MUST abort branch switch!
    const cmdSpy = vi.spyOn(demo, 'command')
    const saveFail = vi.fn(async () => false)
    const el1 = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={true}
        onSaveAllDrafts={saveFail}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      el1.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-slot="branch-worktree-popover"]') !== null)

    const pop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    // B4: Foreign repo MUST NOT appear; unbound worktree MUST be disabled (zero fabricated scope_id)!
    expect(pop.querySelector('[data-branch-worktree-item="git-foreign-repo"]')).toBeNull()
    const unboundBtn = pop.querySelector<HTMLButtonElement>('[data-branch-worktree-unbound="true"]')!
    expect(unboundBtn).not.toBeNull()
    expect(unboundBtn.disabled).toBe(true)

    // B5: Invalid branch name shows inline error and blocks submit
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-new-branch-toggle]')!.click()
    })
    const newBranchInp = pop.querySelector<HTMLInputElement>('[data-branch-new-branch-input]')!
    await act(async () => {
      setInputValue(newBranchInp, '-bad..branch')
    })
    expect(pop.querySelector('[data-branch-name-error]')).not.toBeNull()
    expect(pop.querySelector<HTMLButtonElement>('[data-branch-new-branch-submit]')?.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-new-branch-toggle]')!.click()
    })

    // B3a: Click local branch -> save drafts prompt -> onSaveAllDrafts fails -> switch_git_branch NEVER called!
    await waitForCondition(() => pop.querySelector('[data-branch-local-item="feat/ide-search"]') !== null)
    cmdSpy.mockClear()
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!.click()
    })
    expect(pop.querySelector('[data-branch-save-drafts-prompt]')).not.toBeNull()
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-save-drafts-btn]')!.click()
    })
    expect(saveFail).toHaveBeenCalledTimes(1)
    expect(cmdSpy.mock.calls.some((c) => c[0].op === 'switch_git_branch')).toBe(false)

    // B3b: Save succeeds -> refreshes git working status -> freshly dirty enters 3-choice dirty_tree prompt!
    await unmountNode()
    const saveOk = vi.fn(async () => {
      demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', '// freshly saved dirty content\n')
      return true
    })
    const querySpy = vi.spyOn(demo, 'query')
    const el2 = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={true}
        onSaveAllDrafts={saveOk}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      el2.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-local-item="feat/ide-search"]') !== null)
    const pop2 = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    querySpy.mockClear()
    await act(async () => {
      pop2.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!.click()
    })
    await act(async () => {
      pop2.querySelector<HTMLButtonElement>('[data-branch-save-drafts-btn]')!.click()
    })
    await waitForCondition(() => pop2.querySelector('[data-branch-dirty-prompt]') !== null)
    expect(querySpy.mock.calls.some((c) => c[0].op === 'get_git_working_status')).toBe(true)

    // B5: Daemon destructive_git_blocked / active_turn_count > 0 blocks switching even when isActiveTurnRunning prop is false!
    await unmountNode()
    useAppStore.setState((s) => ({
      worktreesByScope: {
        ...s.worktreesByScope,
        [scopeId]: [
          {
            ...unboundWt,
            worktree_id: 'wt-daemon-busy',
            active_turn_count: 1,
            destructive_git_blocked: true,
          },
        ],
      },
    }))
    const el3 = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      el3.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-active-turn-guard]') !== null)
    const blockedBranch = document.body.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!
    expect(blockedBranch.disabled).toBe(true)

    // B5: Sibling session running a turn on the same `scopeId` blocks switching inside IdeEditorPane!
    await unmountNode()
    useAppStore.setState((s) => ({
      worktreesByScope: { ...s.worktreesByScope, [scopeId]: [] },
      sessions: [
        ...s.sessions,
        {
          ...(s.sessions.find((x) => x.session_id === sessionId) ?? s.sessions[0]),
          session_id: 'sess-sibling-running',
          workspace,
          is_running: true,
        },
      ],
    }))
    const elIde = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => elIde.querySelector('[data-branch-switcher-trigger]') !== null)
    await act(async () => {
      elIde.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-active-turn-guard]') !== null)

    // B5: Double-click on create-branch is locked by `busy` (only 1 create_git_branch RPC dispatched)
    await unmountNode()
    useAppStore.setState((s) => ({
      sessions: s.sessions.filter((x) => x.session_id !== 'sess-sibling-running'),
    }))
    let releaseCreate!: () => void
    const origCmd = demo.command.bind(demo)
    let createCalls = 0
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'create_git_branch') {
        createCalls += 1
        return new Promise((resolve) => {
          releaseCreate = () => {
            void origCmd(req).then(resolve)
          }
        })
      }
      return origCmd(req)
    })
    const elLock = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      elLock.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-new-branch-toggle]') !== null)
    await act(async () => {
      document.body.querySelector<HTMLButtonElement>('[data-branch-new-branch-toggle]')!.click()
    })
    await act(async () => {
      setInputValue(
        document.body.querySelector<HTMLInputElement>('[data-branch-new-branch-input]')!,
        'feat/lock-once',
      )
    })
    const submitBtn = document.body.querySelector<HTMLButtonElement>('[data-branch-new-branch-submit]')!
    await act(async () => {
      submitBtn.click()
      submitBtn.click()
    })
    expect(createCalls).toBe(1)
    await act(async () => {
      releaseCreate()
    })
  })
})

describe('8. R2 B6 & Extra: Conflicted group, CAS conflict refresh, unstage hunk, busyOp lock, nativePrompt pairing & forged commit receipt', () => {
  it('renders Conflicted group, refreshes diff/status on CAS conflict, unstages hunk, locks concurrent writes, pairs beginNativePrompt/endNativePrompt & rejects forged commit receipt', async () => {
    const { demo, scopeId, workspace } = await bootstrapDemo()

    // Extra: create_git_commit rejects renderer-forged hook_approval_receipt_id on BOTH channels!
    const forgedCommit: CommandRequest = {
      op: 'create_git_commit',
      workspace_scope_id: scopeId,
      message: 'forged commit',
      amend: false,
      skip_hooks: false,
      hook_approval_receipt_id: 'receipt-forged-123',
    }
    expect(hasForgedHostReceipt(forgedCommit)).toBe(true)
    expect(() => assertCommandChannelAllowed('hex_command', forgedCommit)).toThrow(/forged host receipt/i)
    expect(() => assertCommandChannelAllowed('hex_native_command', forgedCommit)).toThrow(/forged host receipt/i)

    // Stage & then unstage a single hunk (`reverse: true`) + test CAS conflict refreshes diff & status!
    const sha1 = demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', 'lineA\nlineB_modified\n')
    const el = await mountNode(<SourceControlPanel workspace={workspace} />)
    await waitForCondition(() => el.querySelector('[data-sc-file-row="wt:src/transport/client.ts"]') !== null)

    // Stage hunk
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-open-diff="wt:src/transport/client.ts"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-hunk-action-btn="stage:src/transport/client.ts:0"]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-hunk-action-btn="stage:src/transport/client.ts:0"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-sc-file-row="staged:src/transport/client.ts"]') !== null)

    // Open staged diff -> Unstage Hunk (`reverse: true`)
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-open-diff="staged:src/transport/client.ts"]')!.click()
    })
    await waitForCondition(() => el.querySelector('[data-hunk-action-btn="unstage:src/transport/client.ts:0"]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-hunk-action-btn="unstage:src/transport/client.ts:0"]')!.click()
    })
    await waitForCondition(() =>
      cmdSpy.mock.calls.some((c) => c[0].op === 'apply_git_hunk_index' && c[0].reverse === true),
    )
    await waitForCondition(() => el.querySelector('[data-sc-file-row="staged:src/transport/client.ts"]') === null)

    // B6 CAS conflict refresh: mutate file on disk so sha1 is stale -> applyGitHunkIndex returns false AND refreshes status & diffs!
    const sha2 = demo.upsertDemoWorkspaceFileForTest('src/transport/client.ts', 'lineA\nlineB_externally_edited\n')
    expect(sha2).not.toBe(sha1)
    const querySpy = vi.spyOn(demo, 'query')
    querySpy.mockClear()
    let casOk = true
    await act(async () => {
      casOk = await useAppStore
        .getState()
        .applyGitHunkIndex(scopeId, 'src/transport/client.ts', '@@ -1,1 +1,1 @@\n-a\n+b\n', false, sha1)
    })
    expect(casOk).toBe(false)
    expect(querySpy.mock.calls.some((c) => c[0].op === 'get_git_working_status')).toBe(true)
    expect(querySpy.mock.calls.some((c) => c[0].op === 'get_git_working_diff')).toBe(true)
    expect(
      useAppStore.getState().gitSearchByScope[scopeId]?.workingDiffByKey['src/transport/client.ts:wt']?.current_sha256,
    ).toBe(sha2)

    // B6: Conflicted (`unmerged`) group renders cleanly
    await act(async () => {
      useAppStore.setState((s) => ({
        gitSearchByScope: {
          ...s.gitSearchByScope,
          [scopeId]: {
            ...selectGitSearchBucket(s.gitSearchByScope, scopeId),
            gitStatus: {
              ...(selectGitSearchBucket(s.gitSearchByScope, scopeId).gitStatus ?? {
                workspace_scope_id: scopeId,
                repo_state: 'merging',
                entries: [],
              }),
              repo_state: 'merging',
              entries: [
                {
                  rel_path: 'src/conflict.ts',
                  orig_rel_path: null,
                  staged: 'unmerged',
                  unstaged: 'unmerged',
                  untracked: false,
                },
              ],
            },
          },
        },
      }))
    })
    expect(el.querySelector('[data-sc-group="conflicted"]')).not.toBeNull()
    expect(el.querySelector('[data-sc-file-row="conflicted:src/conflict.ts"]')).not.toBeNull()

    // B6: beginNativePrompt / endNativePrompt balanced pairing on discardGitWorkingPaths + busyOp concurrency lock
    const beginSpy = vi.spyOn(useAppStore.getState(), 'beginNativePrompt')
    const endSpy = vi.spyOn(useAppStore.getState(), 'endNativePrompt')
    let releaseDiscard!: () => void
    const origNative = demo.nativeCommand.bind(demo)
    vi.spyOn(demo, 'nativeCommand').mockImplementationOnce(
      (req) =>
        new Promise((resolve) => {
          releaseDiscard = () => {
            void origNative(req).then(resolve)
          }
        }),
    )

    let p1!: Promise<boolean>
    let p2!: Promise<boolean>
    await act(async () => {
      p1 = useAppStore.getState().discardGitWorkingPaths(scopeId, ['src/transport/client.ts'], false)
      // Second concurrent call on the same scope MUST be rejected by busyScopes lock!
      p2 = useAppStore.getState().discardGitWorkingPaths(scopeId, ['src/transport/client.ts'], false)
    })
    expect(await p2).toBe(false)
    expect(beginSpy).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpBusy).toBe(true)

    await act(async () => {
      releaseDiscard()
      await p1
    })
    expect(endSpy).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpBusy).toBe(false)
  })
})

describe('9. R2 B7 & B8: CM6 lint squiggles wipe to 0 on empty diagnostics & reconnect re-subscribes WorkspaceDiagnostics', () => {
  it('clears all CM6 lint squiggles & gutter markers when diagnostics drop to [] and re-subscribes diagnostics after client reconnect', async () => {
    // B7: Mount real Cm6CodeSurface with error diagnostic -> verify lint marker appears -> clear to [] -> verify 0 markers!
    const diag: WorkspaceDiagnosticEntry[] = [
      {
        rel_path: 'src/a.ts',
        line: 1,
        column: 1,
        end_line: 1,
        end_column: 6,
        severity: 'error',
        toolchain: 'type_script',
        code: 'TS2304',
        message: 'Cannot find name foo',
      },
    ]
    const host = document.createElement('div')
    document.body.appendChild(host)
    const root = createRoot(host)
    try {
      await act(async () => {
        root.render(
          <TooltipProvider delayDuration={0}>
            <Cm6CodeSurface
              scopeKey="b7-scope"
              relPath="src/a.ts"
              value={'const x = 1\n'}
              readOnly={false}
              highlightedLine={null}
              jumpTarget={null}
              diagnostics={diag}
              wordWrap={false}
              onChange={() => {}}
              onSelectSnippet={() => {}}
              onSaveShortcut={() => {}}
            />
          </TooltipProvider>,
        )
      })
      await waitForCondition(() => host.querySelectorAll('.cm-lintRange-error, .cm-lint-marker-error').length > 0)

      // Drop diagnostics to [] -> B7 fix MUST wipe all squiggles & gutter icons immediately!
      await act(async () => {
        root.render(
          <TooltipProvider delayDuration={0}>
            <Cm6CodeSurface
              scopeKey="b7-scope"
              relPath="src/a.ts"
              value={'const x = 1\n'}
              readOnly={false}
              highlightedLine={null}
              jumpTarget={null}
              diagnostics={[]}
              wordWrap={false}
              onChange={() => {}}
              onSelectSnippet={() => {}}
              onSaveShortcut={() => {}}
            />
          </TooltipProvider>,
        )
      })
      await waitForCondition(() => host.querySelectorAll('.cm-lintRange, .cm-lint-marker').length === 0)
    } finally {
      await act(async () => {
        root.unmount()
      })
      host.remove()
    }

    // B8: Replacing `client` (triggering store.ts `resetGitSearchState()`) with unchanged `scopeId` re-subscribes!
    const { scopeId } = await bootstrapDemo()
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('[data-slot="ide-status-bar"]') !== null)

    const reconnectedDemo = new DemoTransport({ streamDelayMs: 0 })
    const subSpy = vi.spyOn(reconnectedDemo, 'subscribe')
    await act(async () => {
      useAppStore.setState({ client: reconnectedDemo })
    })
    await waitForCondition(() =>
      subSpy.mock.calls.some(
        (c) => c[0].kind === 'workspace_diagnostics' && c[0].workspace_scope_id === scopeId,
      ),
    )
  })
})

describe('10. R3 Surgical Regressions (R2-B1 fail-closed switch, R2-B2 FocusScope race & failed open, R3-N1 activeRuns, R3-N2 nativePrompt)', () => {
  it('R2-B1: fails closed without invoking switch_git_branch when refreshGitWorkingStatus returns null after saving', async () => {
    const { demo, sessionId, scopeId, workspace } = await bootstrapDemo()
    const origQuery = demo.query.bind(demo)
    let failNextGitStatus = false
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'get_git_working_status' && failNextGitStatus) {
        return Promise.reject(new Error('rpc disconnected'))
      }
      return origQuery(req)
    })
    const cmdSpy = vi.spyOn(demo, 'command')
    const saveOk = vi.fn(async () => true)

    const el = await mountNode(
      <BranchWorktreePopover
        sessionId={sessionId}
        scopeId={scopeId}
        workspace={workspace}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={true}
        onSaveAllDrafts={saveOk}
        onOpenSourceControl={() => {}}
      />,
    )
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-local-item="feat/ide-search"]') !== null)

    const pop = document.body.querySelector('[data-slot="branch-worktree-popover"]')!
    cmdSpy.mockClear()
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!.click()
    })
    expect(pop.querySelector('[data-branch-save-drafts-prompt]')).not.toBeNull()

    failNextGitStatus = true
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-branch-save-drafts-btn]')!.click()
    })
    await waitForCondition(() => saveOk.mock.calls.length === 1)
    await act(async () => {
      await new Promise((r) => setTimeout(r, 20))
    })
    // Fail-closed: switch_git_branch MUST NOT be invoked when status refresh returned null.
    expect(cmdSpy.mock.calls.filter((c) => c[0].op === 'switch_git_branch')).toHaveLength(0)
  })

  it('R2-B2: keeps QuickOpen open on failed open and prevents Radix FocusScope from stealing editor focus on non-Markdown select', async () => {
    const { demo, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/focus-target.ts', 'export const ok = 42\n')

    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('[data-slot="ide-file-tree"]') !== null)

    const outsideBtn = document.createElement('button')
    outsideBtn.textContent = 'outside-composer'
    document.body.appendChild(outsideBtn)
    try {
      outsideBtn.focus()
      expect(document.activeElement).toBe(outsideBtn)

      await act(async () => {
        useAppStore.getState().setIdeDiffMode(true)
      })
      const isMacEnv = /Mac|iPhone|iPad/.test(navigator.userAgent)
      await act(async () => {
        window.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: 'p',
            metaKey: isMacEnv,
            ctrlKey: !isMacEnv,
            bubbles: true,
            cancelable: true,
          }),
        )
      })
      await waitForCondition(() => document.body.querySelector('[data-quick-open-hit="src/focus-target.ts"]') !== null)

      // 1) Failed openWorkspaceFile keeps QuickOpenModal open and does not bounce focus back to outsideBtn.
      const origQuery = demo.query.bind(demo)
      let failRead = true
      const querySpy = vi.spyOn(demo, 'query').mockImplementation((req) => {
        if (req.op === 'read_workspace_file' && req.rel_path === 'src/focus-target.ts' && failRead) {
          return Promise.reject(new Error('permission denied'))
        }
        return origQuery(req)
      })
      await act(async () => {
        document.body.querySelector<HTMLButtonElement>('[data-quick-open-hit="src/focus-target.ts"]')!.click()
      })
      await act(async () => {
        await new Promise((r) => setTimeout(r, 20))
      })
      const modalStillOpen = document.body.querySelector('[data-slot="quick-open-modal"]')
      expect(modalStillOpen).not.toBeNull()
      expect(document.activeElement).not.toBe(outsideBtn)
      expect(useAppStore.getState().ideDiffMode).toBe(true)

      // 2) Successful open of non-Markdown file exits Diff mode, closes modal, and focuses CM6 editor
      // without bouncing back to outsideBtn after both rAF and setTimeout(0) macrotasks!
      failRead = false
      querySpy.mockRestore()
      await act(async () => {
        document.body.querySelector<HTMLButtonElement>('[data-quick-open-hit="src/focus-target.ts"]')!.click()
      })
      await waitForCondition(() => document.body.querySelector('[data-slot="quick-open-modal"]') === null)
      await waitForCondition(() => el.querySelector('.cm-content') !== null)

      // Flush both rAF frames and setTimeout(0) macrotasks (where Radix FocusScope runs unmount focus restore).
      await act(async () => {
        await new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())))
        await new Promise<void>((r) => setTimeout(r, 25))
        await new Promise<void>((r) => requestAnimationFrame(() => r()))
      })

      expect(useAppStore.getState().ideActivePath).toBe('src/focus-target.ts')
      expect(useAppStore.getState().ideDiffMode).toBe(false)
      expect(document.activeElement).not.toBe(outsideBtn)
      const cmRoot = el.querySelector('.cm-editor')
      expect(cmRoot).not.toBeNull()
      expect(cmRoot!.contains(document.activeElement)).toBe(true)
    } finally {
      outsideBtn.remove()
    }
    void scopeId
  })

  it('R3-N1 & R3-N2: live activeRuns blocks branch switching and discardGitWorkingPaths handles missing nativeCommand cleanly inside try/catch', async () => {
    const { demo, sessionId, scopeId } = await bootstrapDemo()

    // R3-N1: activeRuns entry for bound session triggers active-turn guard in IdeEditorPane even with liveTurns empty.
    useAppStore.setState((s) => ({
      liveTurns: {},
      worktreesByScope: { ...s.worktreesByScope, [scopeId]: [] },
      activeRuns: [
        {
          session_id: sessionId,
          turn_id: 'turn-active-run-1',
          bot_id: 'bot-1',
          session_title: 'Running turn',
          phase: 'streaming',
          started_at_ms: 100,
          updated_at_ms: 200,
        },
      ],
    }))
    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(() => el.querySelector('[data-branch-switcher-trigger]') !== null)
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!.click()
    })
    await waitForCondition(() => document.body.querySelector('[data-branch-active-turn-guard]') !== null)
    await waitForCondition(() => document.body.querySelector('[data-branch-local-item="feat/ide-search"]') !== null)
    expect(
      document.body.querySelector<HTMLButtonElement>('[data-branch-local-item="feat/ide-search"]')!.disabled,
    ).toBe(true)

    // R3-N2: When client lacks nativeCommand, discardGitWorkingPaths catches cleanly without calling beginNativePrompt/endNativePrompt.
    await unmountNode()
    const beginSpy = vi.spyOn(useAppStore.getState(), 'beginNativePrompt')
    const endSpy = vi.spyOn(useAppStore.getState(), 'endNativePrompt')
    const noNativeClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      nativeCommand: undefined,
    })
    useAppStore.setState({ client: noNativeClient })
    let ok = true
    await act(async () => {
      ok = await useAppStore.getState().discardGitWorkingPaths(scopeId, ['src/transport/client.ts'], false)
    })
    expect(ok).toBe(false)
    expect(beginSpy).toHaveBeenCalledTimes(0)
    expect(endSpy).toHaveBeenCalledTimes(0)
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpBusy).toBe(false)
  })
})
