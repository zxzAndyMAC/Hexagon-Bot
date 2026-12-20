// Extracted Worktree, GitHub & SCM Hook slice (D1 slimming + A1 GitHub RPC wiring, <= 580L).
// Zero hardcoded organization names: derives account scope from authoritative resolved Git remote.
import type {
  GitHubQueryKind,
  GitHubSummaryPage,
  GitRemoteInfo,
  HookApprovalRequestSummary,
  HookExecutionOutcome,
  NeedsYouDecision,
  NeedsYouEntry,
  ProtocolError,
  SafeU64,
  ScmAccountScope,
  ScmHookActionKind,
  ScmRequestPriority,
  SessionId,
  WorkspaceScopeId,
  WorktreeId,
  WorktreeReclaimOutcome,
  WorktreeReclaimStage,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import type { ToastTone } from '@/components/ui/sonner'
import { normalizeProtocolError, type HexClient } from '@/transport'

export interface GitHubPrWatchState {
  repository: string
  prNumber: SafeU64
  autoFixMaxAttempts: number
  watchGeneration: SafeU64
  watchedAtMs: SafeU64
}

export interface GitHubFailedCheckLogState {
  runId: SafeU64
  repository: string
  logExcerpt: string
  truncated: boolean
  redacted: boolean
  fetchedAtMs: SafeU64
}

export interface WorktreeGitHubSlice {
  worktreesByScope: Record<WorkspaceScopeId, WorktreeSummary[]>
  reclaimingWorktreeIds: Record<WorktreeId, boolean>
  worktreeReclaimNotice: {
    workspaceScopeId: WorkspaceScopeId
    worktreeId: WorktreeId
    outcome: WorktreeReclaimOutcome
  } | null
  gitRemoteByScope: Record<WorkspaceScopeId, GitRemoteInfo | null>
  githubSummaryByScope: Record<WorkspaceScopeId, GitHubSummaryPage | null>
  githubLoading: boolean
  githubPrWatchByKey: Record<string, GitHubPrWatchState>
  githubFailedCheckLogsByRunId: Record<string, GitHubFailedCheckLogState>
  pendingHookPlan: HookApprovalRequestSummary | null
  lastHookOutcome: HookExecutionOutcome | null

  refreshWorktrees: (workspaceScopeId: WorkspaceScopeId) => Promise<WorktreeSummary[]>
  createManagedWorktree: (
    workspaceScopeId: WorkspaceScopeId,
    branchName: string,
    baseRef?: string | null,
  ) => Promise<WorktreeSummary | null>
  switchWorktreeBranch: (
    worktreeId: WorktreeId,
    workspaceScopeId: WorkspaceScopeId,
    branchName: string,
  ) => Promise<WorktreeSummary | null>
  reclaimManagedWorktree: (
    worktreeId: WorktreeId,
    workspaceScopeId: WorkspaceScopeId,
    stage?: WorktreeReclaimStage,
  ) => Promise<WorktreeReclaimOutcome | null>
  clearWorktreeReclaimNotice: () => void
  resolveWorkspaceGitRemote: (workspaceScopeId: WorkspaceScopeId) => Promise<GitRemoteInfo | null>
  fetchGitHubSummary: (
    workspaceScopeId: WorkspaceScopeId,
    repository: string,
    query?: GitHubQueryKind,
    priority?: ScmRequestPriority,
  ) => Promise<GitHubSummaryPage | null>
  createGitHubPullRequest: (args: {
    workspaceScopeId: WorkspaceScopeId
    worktreeId: WorktreeId
    title: string
    body: string
    baseBranch: string
    draft?: boolean
  }) => Promise<{ repository: string; prNumber: SafeU64; url: string; headRef: string; baseRef: string; draft: boolean } | null>
  fetchGitHubFailedCheckLogs: (args: {
    workspaceScopeId: WorkspaceScopeId
    repository: string
    runId: SafeU64
    maxBytes?: number | null
    accountScope?: ScmAccountScope
  }) => Promise<GitHubFailedCheckLogState | null>
  watchGitHubPullRequest: (args: {
    sessionId: SessionId
    workspaceScopeId: WorkspaceScopeId
    repository: string
    prNumber: SafeU64
    autoFixMaxAttempts?: number
    accountScope?: ScmAccountScope
  }) => Promise<GitHubPrWatchState | null>
  prepareScmHookPlan: (
    worktreeId: WorktreeId,
    action: ScmHookActionKind,
    hooksEnabledByUser?: boolean,
  ) => Promise<HookApprovalRequestSummary | null>
  executeApprovedScmHook: (plan: HookApprovalRequestSummary) => Promise<HookExecutionOutcome | null>
  clearPendingHookPlan: () => void
}

export interface WorktreeGitHubHostState extends WorktreeGitHubSlice {
  client: HexClient
  needsYouEntries: NeedsYouEntry[]
  resolveNeedsYou: (
    entry: NeedsYouEntry,
    decision: NeedsYouDecision,
    note?: string | null,
  ) => Promise<'resolved' | 'cancelled' | 'failed'>
  pushToast: (toast: { tone: ToastTone; text: string; code?: string }) => number
}

function deriveAccountScope(
  remote: GitRemoteInfo | null | undefined,
  repository: string,
): ScmAccountScope {
  if (remote && remote.host.trim() && remote.owner.trim()) {
    return { host: remote.host.trim(), account_id: remote.owner.trim() }
  }
  const owner = repository.split('/')[0]?.trim()
  return {
    host: 'github.com',
    account_id: owner && owner.length > 0 ? owner : 'workspace',
  }
}

export function createWorktreeGitHubSlice<T extends WorktreeGitHubHostState>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
  deps: { pushErrorToast: (error: ProtocolError) => number },
): WorktreeGitHubSlice {
  return {
    worktreesByScope: {},
    reclaimingWorktreeIds: {},
    worktreeReclaimNotice: null,
    gitRemoteByScope: {},
    githubSummaryByScope: {},
    githubLoading: false,
    githubPrWatchByKey: {},
    githubFailedCheckLogsByRunId: {},
    pendingHookPlan: null,
    lastHookOutcome: null,

    refreshWorktrees: async (workspaceScopeId) => {
      const client = get().client
      try {
        const res = await client.query({ op: 'list_worktrees', workspace_scope_id: workspaceScopeId })
        if (get().client !== client) return []
        if (res.op === 'worktree_list') {
          set((s) => ({
            worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: res.worktrees },
          }) as Partial<T>)
          return res.worktrees
        }
        return []
      } catch (err) {
        if (get().client !== client) return []
        deps.pushErrorToast(normalizeProtocolError(err))
        return []
      }
    },

    createManagedWorktree: async (workspaceScopeId, branchName, baseRef = null) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'create_managed_worktree',
          workspace_scope_id: workspaceScopeId,
          branch_name: branchName,
          base_ref: baseRef,
          account_scope: null,
        })
        if (get().client !== client) return null
        if (res.op === 'worktree_created') {
          set((s) => ({
            worktreesByScope: {
              ...s.worktreesByScope,
              [workspaceScopeId]: [...(s.worktreesByScope[workspaceScopeId] ?? []), res.worktree],
            },
            worktreeReclaimNotice: null,
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeCreatedToast', { branch: res.worktree.branch_name }) })
          return res.worktree
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    switchWorktreeBranch: async (worktreeId, workspaceScopeId, branchName) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'switch_worktree_branch',
          worktree_id: worktreeId,
          branch_name: branchName,
        })
        if (get().client !== client) return null
        if (res.op === 'worktree_switched') {
          set((s) => ({
            worktreesByScope: {
              ...s.worktreesByScope,
              [workspaceScopeId]: (s.worktreesByScope[workspaceScopeId] ?? []).map((w) =>
                w.worktree_id === worktreeId ? res.worktree : w,
              ),
            },
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeSwitchedToast', { branch: res.worktree.branch_name }) })
          return res.worktree
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    reclaimManagedWorktree: async (worktreeId, workspaceScopeId, stage) => {
      const client = get().client
      if (stage !== undefined) {
        try {
          const res = await client.command({ op: 'reclaim_managed_worktree', worktree_id: worktreeId, stage })
          if (get().client !== client) return null
          if (res.op === 'worktree_reclaimed') {
            set({ worktreeReclaimNotice: { workspaceScopeId, worktreeId, outcome: res.outcome } } as Partial<T>)
            if (res.outcome.kind === 'transitioned') await get().refreshWorktrees(workspaceScopeId)
            return res.outcome
          }
          return null
        } catch (err) {
          if (get().client !== client) return null
          deps.pushErrorToast(normalizeProtocolError(err))
          return null
        }
      }

      if (get().reclaimingWorktreeIds[worktreeId]) return null
      set((s) => ({ reclaimingWorktreeIds: { ...s.reclaimingWorktreeIds, [worktreeId]: true } }) as Partial<T>)
      try {
        const wt = (get().worktreesByScope[workspaceScopeId] ?? []).find((w) => w.worktree_id === worktreeId)
        const lifecycleKind = wt?.lifecycle.kind ?? 'active'
        if (lifecycleKind === 'reaped' && wt) {
          await get().refreshWorktrees(workspaceScopeId)
          return get().client === client ? { kind: 'transitioned', lifecycle: wt.lifecycle } : null
        }
        const stages: WorktreeReclaimStage[] =
          lifecycleKind === 'active'
            ? ['begin_quiesce', 'tombstone_to_trash', 'complete_reap']
            : lifecycleKind === 'quiescing'
              ? ['tombstone_to_trash', 'complete_reap']
              : lifecycleKind === 'tombstoned_in_trash'
                ? ['complete_reap']
                : []

        let anyTransitioned = false
        let lastOutcome: WorktreeReclaimOutcome | null = null
        for (const nextStage of stages) {
          if (get().client !== client) return null
          try {
            const res = await client.command({ op: 'reclaim_managed_worktree', worktree_id: worktreeId, stage: nextStage })
            if (get().client !== client) return null
            if (res.op === 'worktree_reclaimed') {
              set({ worktreeReclaimNotice: { workspaceScopeId, worktreeId, outcome: res.outcome } } as Partial<T>)
              if (res.outcome.kind !== 'transitioned') {
                if (anyTransitioned) await get().refreshWorktrees(workspaceScopeId)
                return get().client === client ? res.outcome : null
              }
              anyTransitioned = true
              lastOutcome = res.outcome
              if (res.outcome.lifecycle.kind === 'reaped') break
            } else {
              if (anyTransitioned) await get().refreshWorktrees(workspaceScopeId)
              return null
            }
          } catch (err) {
            if (get().client !== client) return null
            deps.pushErrorToast(normalizeProtocolError(err))
            if (anyTransitioned) await get().refreshWorktrees(workspaceScopeId)
            return null
          }
        }
        if (get().client !== client) return null
        await get().refreshWorktrees(workspaceScopeId)
        return get().client === client ? lastOutcome : null
      } finally {
        if (get().client === client) {
          set((s) => {
            const next = { ...s.reclaimingWorktreeIds }
            delete next[worktreeId]
            return { reclaimingWorktreeIds: next } as Partial<T>
          })
        }
      }
    },

    clearWorktreeReclaimNotice: () => set({ worktreeReclaimNotice: null } as Partial<T>),

    resolveWorkspaceGitRemote: async (workspaceScopeId) => {
      const client = get().client
      try {
        const res = await client.query({
          op: 'resolve_workspace_git_remote',
          workspace_scope_id: workspaceScopeId,
        })
        if (get().client !== client) return null
        if (res.op === 'workspace_git_remote') {
          const remote = res.remote ?? null
          set((s) => ({
            gitRemoteByScope: { ...s.gitRemoteByScope, [workspaceScopeId]: remote },
          }) as Partial<T>)
          return remote
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    fetchGitHubSummary: async (
      workspaceScopeId,
      repository,
      query = { kind: 'pull_requests', page: 1 },
      priority = 'user_initiated',
    ) => {
      const client = get().client
      set({ githubLoading: true } as Partial<T>)
      try {
        const remote = get().gitRemoteByScope[workspaceScopeId]
        const accountScope = deriveAccountScope(remote, repository)
        const res = await client.query({
          op: 'fetch_git_hub_summary',
          account_scope: accountScope,
          repository,
          query,
          priority,
        })
        if (get().client !== client) return null
        if (res.op === 'git_hub_summary') {
          set((s) => ({
            githubLoading: false,
            githubSummaryByScope: { ...s.githubSummaryByScope, [workspaceScopeId]: res.summary },
          }) as Partial<T>)
          return res.summary
        }
        set({ githubLoading: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client !== client) return null
        set({ githubLoading: false } as Partial<T>)
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    createGitHubPullRequest: async ({ workspaceScopeId, worktreeId, title, body, baseBranch, draft = false }) => {
      const client = get().client
      try {
        const payload = {
          op: 'create_git_hub_pull_request' as const,
          workspace_scope_id: workspaceScopeId,
          worktree_id: worktreeId,
          title,
          body,
          base_branch: baseBranch,
          draft,
          host_approval_receipt_id: null,
        }
        const res = client.mode === 'tauri' && client.nativeCommand
          ? await client.nativeCommand(payload)
          : await client.command(payload)
        if (get().client !== client) return null
        if (res.op === 'git_hub_pull_request_created') {
          return {
            repository: res.repository,
            prNumber: res.pr_number,
            url: res.url,
            headRef: res.head_ref,
            baseRef: res.base_ref,
            draft: res.draft,
          }
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    fetchGitHubFailedCheckLogs: async ({ workspaceScopeId, repository, runId, maxBytes = 16_384, accountScope }) => {
      const client = get().client
      try {
        const resolvedScope = accountScope ?? deriveAccountScope(get().gitRemoteByScope[workspaceScopeId], repository)
        const res = await client.query({
          op: 'fetch_git_hub_failed_check_logs',
          account_scope: resolvedScope,
          repository,
          run_id: runId,
          max_bytes: maxBytes,
        })
        if (get().client !== client) return null
        if (res.op === 'git_hub_failed_check_logs') {
          const entry: GitHubFailedCheckLogState = {
            runId: res.run_id,
            repository: res.repository,
            logExcerpt: res.log_excerpt,
            truncated: res.truncated,
            redacted: res.redacted,
            fetchedAtMs: res.fetched_at_ms,
          }
          set((s) => ({
            githubFailedCheckLogsByRunId: {
              ...s.githubFailedCheckLogsByRunId,
              [String(runId)]: entry,
            },
          }) as Partial<T>)
          return entry
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    watchGitHubPullRequest: async ({
      sessionId,
      workspaceScopeId,
      repository,
      prNumber,
      autoFixMaxAttempts = 1,
      accountScope,
    }) => {
      const client = get().client
      try {
        const resolvedScope = accountScope ?? deriveAccountScope(get().gitRemoteByScope[workspaceScopeId], repository)
        const res = await client.command({
          op: 'watch_git_hub_pull_request',
          session_id: sessionId,
          account_scope: resolvedScope,
          repository,
          pr_number: prNumber,
          auto_fix_max_attempts: Math.max(0, Math.min(2, autoFixMaxAttempts)),
        })
        if (get().client !== client) return null
        if (res.op === 'git_hub_pull_request_watched') {
          const watch: GitHubPrWatchState = {
            repository: res.repository,
            prNumber: res.pr_number,
            autoFixMaxAttempts: res.auto_fix_max_attempts,
            watchGeneration: res.watch_generation,
            watchedAtMs: res.watched_at_ms,
          }
          set((s) => ({
            githubPrWatchByKey: {
              ...s.githubPrWatchByKey,
              [`${res.repository}#${res.pr_number}`]: watch,
            },
          }) as Partial<T>)
          return watch
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    prepareScmHookPlan: async (worktreeId, action, hooksEnabledByUser = true) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'prepare_scm_hook_plan',
          worktree_id: worktreeId,
          action,
          hooks_enabled_by_user: hooksEnabledByUser,
        })
        if (get().client !== client) return null
        if (res.op === 'scm_hook_plan_prepared') {
          set({ pendingHookPlan: res.plan, lastHookOutcome: null } as Partial<T>)
          return res.plan
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    executeApprovedScmHook: async (plan) => {
      const state = get()
      const client = state.client
      try {
        if (client.mode === 'tauri') {
          const entry = state.needsYouEntries.find(
            (e) => e.detail.kind === 'hook_approval' && e.detail.summary.plan_id === plan.plan_id,
          )
          if (!entry) {
            get().pushToast({ tone: 'err', text: i18n.t('needsYou.missingAuthoritativeEntry') })
            return null
          }
          const status = await state.resolveNeedsYou(entry, { kind: 'approve' }, null)
          if (get().client !== client) return null
          if (status === 'resolved') {
            const outcome: HookExecutionOutcome = { kind: 'executed_approved', plan_id: plan.plan_id, combined_digest: plan.combined_digest }
            set({ pendingHookPlan: null, lastHookOutcome: outcome } as Partial<T>)
            return outcome
          }
          return null
        }
        const res = await client.command({
          op: 'execute_approved_scm_hook',
          plan_id: plan.plan_id,
          worktree_id: plan.worktree_id,
          expected_combined_digest: plan.combined_digest,
          verified_identities: plan.hooks.map((h) => h.identity),
          hooks_enabled_by_user: plan.hooks_enabled_by_user,
        })
        if (get().client !== client) return null
        if (res.op === 'scm_hook_executed') {
          set({ pendingHookPlan: null, lastHookOutcome: res.outcome } as Partial<T>)
          if (res.outcome.kind === 'executed_approved' || res.outcome.kind === 'executed_with_hooks_disabled') {
            get().pushToast({ tone: 'ok', text: i18n.t('git.hookExecutedToast') })
          } else {
            get().pushToast({ tone: 'err', text: i18n.t('git.hookRejectedToast') })
          }
          return res.outcome
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        deps.pushErrorToast(normalizeProtocolError(err))
        return null
      }
    },

    clearPendingHookPlan: () => set({ pendingHookPlan: null } as Partial<T>),
  }
}
