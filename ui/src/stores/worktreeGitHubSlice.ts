// Extracted Worktree, GitHub & SCM Hook slice (D1 slimming + C2 P0-8 GitHub closure, <= 580L).
// Zero hardcoded organization names; monotonic staleness guards; fail-closed PR approval receipt semantics.
import {
  MAX_GITHUB_AUTO_FIX_ATTEMPTS,
  MAX_GITHUB_CHECK_LOG_BYTES,
  type GitHubQueryKind, type GitHubSummaryPage, type GitRemoteInfo, type GitWorkingStatus,
  type HookApprovalRequestSummary, type HookExecutionOutcome, type NeedsYouDecision,
  type NeedsYouEntry, type ProtocolError, type SafeU64, type ScmAccountScope,
  type ScmHookActionKind, type ScmRequestPriority, type SessionId, type WorkspaceScopeId,
  type WorktreeId, type WorktreeReclaimOutcome, type WorktreeReclaimStage, type WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatBranchSwitchError, formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import type { ToastTone } from '@/components/ui/sonner'
import { normalizeProtocolError, type HexClient } from '@/transport'
import type { GitOpErrorRecord, GitSearchScopeBucket } from './gitSearchSlice'
import { computeWorkspaceCheckoutSig, type IdeWorkspaceSlice } from './ideWorkspaceSlice'

export interface GitHubPrWatchState {
  repository: string; prNumber: SafeU64; autoFixMaxAttempts: number; attemptsUsed: number
  headSha: string | null; watchGeneration: SafeU64; watchedAtMs: SafeU64
}

export interface GitHubFailedCheckLogState {
  runId: SafeU64; repository: string; headSha: string | null
  logExcerpt: string; truncated: boolean; redacted: boolean; fetchedAtMs: SafeU64
}

export type CreateGitHubPrResult =
  | { ok: true; pr: { repository: string; prNumber: SafeU64; url: string; headRef: string; baseRef: string; draft: boolean } }
  | { ok: false; error: string; cancelled?: boolean }

export interface WorktreeGitHubSlice {
  worktreesByScope: Record<WorkspaceScopeId, WorktreeSummary[]>
  selectingWorktreeId: WorktreeId | null
  reclaimingWorktreeIds: Record<WorktreeId, boolean>
  worktreeReclaimNotice: { workspaceScopeId: WorkspaceScopeId; worktreeId: WorktreeId; outcome: WorktreeReclaimOutcome } | null
  gitRemoteByScope: Record<WorkspaceScopeId, GitRemoteInfo | null>
  gitRemoteLoadedByScope: Record<WorkspaceScopeId, boolean>
  githubHeadShaByScope: Record<WorkspaceScopeId, string | null>
  githubSummaryByScope: Record<WorkspaceScopeId, GitHubSummaryPage | null>
  githubLoading: boolean
  githubPrWatchByKey: Record<string, GitHubPrWatchState>
  githubWatchPendingByKey: Record<string, boolean>
  githubFailedCheckLogsByRunId: Record<string, GitHubFailedCheckLogState>
  githubCheckLogLoadingByRunId: Record<string, boolean>
  githubCheckLogErrorByRunId: Record<string, string | null>
  githubCreatingPrByWorktree: Record<string, boolean>
  pendingHookPlan: HookApprovalRequestSummary | null
  lastHookOutcome: HookExecutionOutcome | null

  refreshWorktrees: (workspaceScopeId: WorkspaceScopeId) => Promise<WorktreeSummary[]>
  createManagedWorktree: (workspaceScopeId: WorkspaceScopeId, branchName: string, baseRef?: string | null) => Promise<WorktreeSummary | null>
  switchWorktreeBranch: (worktreeId: WorktreeId, workspaceScopeId: WorkspaceScopeId, branchName: string) => Promise<WorktreeSummary | null>
  selectActiveWorktree: (workspaceScopeId: WorkspaceScopeId, worktreeId: WorktreeId) => Promise<WorktreeSummary | null>
  reclaimManagedWorktree: (worktreeId: WorktreeId, workspaceScopeId: WorkspaceScopeId, stage?: WorktreeReclaimStage) => Promise<WorktreeReclaimOutcome | null>
  clearWorktreeReclaimNotice: () => void
  resolveWorkspaceGitRemote: (workspaceScopeId: WorkspaceScopeId) => Promise<GitRemoteInfo | null>
  invalidateGitHubCheckState: (workspaceScopeId: WorkspaceScopeId, nextHeadSha: string | null, repository?: string | null) => void
  fetchGitHubSummary: (
    workspaceScopeId: WorkspaceScopeId, repository: string,
    query?: GitHubQueryKind, priority?: ScmRequestPriority, headSha?: string | null,
  ) => Promise<GitHubSummaryPage | null>
  createGitHubPullRequest: (args: {
    workspaceScopeId: WorkspaceScopeId; worktreeId: WorktreeId; title: string; body: string
    baseBranch: string; draft?: boolean; demoApproved?: boolean
  }) => Promise<CreateGitHubPrResult>
  fetchGitHubFailedCheckLogs: (args: {
    workspaceScopeId: WorkspaceScopeId; repository: string; runId: SafeU64
    maxBytes?: number | null; headSha?: string | null; accountScope?: ScmAccountScope
  }) => Promise<GitHubFailedCheckLogState | null>
  watchGitHubPullRequest: (args: {
    sessionId: SessionId; workspaceScopeId: WorkspaceScopeId; repository: string; prNumber: SafeU64
    autoFixMaxAttempts?: number; headSha?: string | null; accountScope?: ScmAccountScope
  }) => Promise<GitHubPrWatchState | null>
  prepareScmHookPlan: (worktreeId: WorktreeId, action: ScmHookActionKind, hooksEnabledByUser?: boolean) => Promise<HookApprovalRequestSummary | null>
  executeApprovedScmHook: (plan: HookApprovalRequestSummary) => Promise<HookExecutionOutcome | null>
  clearPendingHookPlan: () => void
}

export interface WorktreeGitHubHostState extends WorktreeGitHubSlice {
  client: HexClient
  needsYouEntries: NeedsYouEntry[]
  resolveNeedsYou: (entry: NeedsYouEntry, decision: NeedsYouDecision, note?: string | null) => Promise<'resolved' | 'cancelled' | 'failed'>
  pushToast: (toast: { tone: ToastTone; text: string; code?: string }) => number
  gitSearchByScope?: Record<string, GitSearchScopeBucket>
  setGitOpError?: (scopeId: WorkspaceScopeId, error: GitOpErrorRecord | null) => void
  clearGitOpError?: (scopeId: WorkspaceScopeId) => void
  ideGitStatusByScope?: Record<WorkspaceScopeId, GitWorkingStatus | null>
  refreshGitWorkingStatus?: (scopeId: WorkspaceScopeId) => Promise<unknown>
  listGitBranches?: (scopeId: WorkspaceScopeId, limit?: number | null) => Promise<unknown>
  loadGitCommitLog?: (
    scopeId: WorkspaceScopeId,
    opts?: { cursor?: string | null; limit?: number | null; append?: boolean },
  ) => Promise<unknown>
  reconcileIdeTabsForCheckout?: IdeWorkspaceSlice['reconcileIdeTabsForCheckout']
  onLinkedWorktreeBound?: (scopeId: WorkspaceScopeId) => Promise<void>
  bumpWorkspaceTreeVersion?: (scopeId: WorkspaceScopeId) => void
  refreshSkills?: (workspaceScopeId?: WorkspaceScopeId | null, botId?: string | null) => Promise<unknown>
}

export function checkLogCacheKey(repository: string, runId: SafeU64): string {
  return `${repository}:${runId}`
}

/** Selects authoritative `head_oid` strictly from `active` worktrees (prefers `preferredBranch` when provided). */
export function selectActiveWorktreeHeadOid(
  worktrees: readonly WorktreeSummary[],
  preferredBranch?: string | null,
): string | null {
  const active = worktrees.filter((w) => w.lifecycle.kind === 'active' && Boolean(w.head_oid?.trim()))
  if (active.length === 0) return null
  const trimmed = preferredBranch?.trim()
  if (trimmed) {
    const match = active.find((w) => w.branch_name === trimmed)
    if (match?.head_oid) return match.head_oid.trim()
  }
  return active[0].head_oid?.trim() ?? null
}

function deriveAccountScope(remote: GitRemoteInfo | null | undefined, repository: string): ScmAccountScope {
  if (remote && remote.host.trim() && remote.owner.trim()) {
    return { host: remote.host.trim(), account_id: remote.owner.trim() }
  }
  const owner = repository.split('/')[0]?.trim()
  return { host: 'github.com', account_id: owner && owner.length > 0 ? owner : 'workspace' }
}

export function createWorktreeGitHubSlice<T extends WorktreeGitHubHostState>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
  deps: { pushErrorToast: (error: ProtocolError) => number },
): WorktreeGitHubSlice {
  const remoteSeqByScope = new Map<WorkspaceScopeId, number>()
  const summarySeqByScopeKind = new Map<string, number>()
  const pendingSummaryByClient = new WeakMap<HexClient, number>()
  const checkLogSeqByRunId = new Map<string, number>()
  const bumpPending = (client: HexClient, delta: 1 | -1): number => {
    const next = Math.max(0, (pendingSummaryByClient.get(client) ?? 0) + delta)
    pendingSummaryByClient.set(client, next)
    return next
  }

  const findScopeIdByWorktreeId = (worktreeId: WorktreeId): WorkspaceScopeId | null => {
    for (const [scopeId, list] of Object.entries(get().worktreesByScope)) {
      if (list.some((w) => w.worktree_id === worktreeId)) return scopeId
    }
    return null
  }

  const recordWorktreeWriteErr = (
    scopeId: WorkspaceScopeId | null,
    op: string,
    err: unknown,
    formattedMsg?: string,
  ) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    const message = formattedMsg ?? formatProtocolErrorMessage(pe)
    if (scopeId) {
      get().setGitOpError?.(scopeId, { op, message, code: pe.code, surface: 'worktree' })
    }
    get().pushToast({ tone: 'err', text: message, code: pe.code })
    return pe
  }

  return {
    worktreesByScope: {}, selectingWorktreeId: null, reclaimingWorktreeIds: {}, worktreeReclaimNotice: null,
    gitRemoteByScope: {}, gitRemoteLoadedByScope: {}, githubHeadShaByScope: {},
    githubSummaryByScope: {}, githubLoading: false, githubPrWatchByKey: {},
    githubWatchPendingByKey: {}, githubFailedCheckLogsByRunId: {},
    githubCheckLogLoadingByRunId: {}, githubCheckLogErrorByRunId: {},
    githubCreatingPrByWorktree: {}, pendingHookPlan: null, lastHookOutcome: null,

    refreshWorktrees: async (workspaceScopeId) => {
      const client = get().client
      try {
        const res = await client.query({ op: 'list_worktrees', workspace_scope_id: workspaceScopeId })
        if (get().client !== client || res.op !== 'worktree_list') return []
        const nextHeadSha = selectActiveWorktreeHeadOid(res.worktrees)
        const prevHeadSha = get().githubHeadShaByScope[workspaceScopeId]
        const remote = get().gitRemoteByScope[workspaceScopeId]
        const repoSlug = remote ? `${remote.owner}/${remote.repo}` : null
        set((s) => ({ worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: res.worktrees } }) as Partial<T>)
        if (nextHeadSha && prevHeadSha && prevHeadSha !== nextHeadSha) {
          get().invalidateGitHubCheckState(workspaceScopeId, nextHeadSha, repoSlug)
        } else if (nextHeadSha && !prevHeadSha) {
          set((s) => ({ githubHeadShaByScope: { ...s.githubHeadShaByScope, [workspaceScopeId]: nextHeadSha } }) as Partial<T>)
        }
        return res.worktrees
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') deps.pushErrorToast(pe)
        }
        return []
      }
    },

    createManagedWorktree: async (workspaceScopeId, branchName, baseRef = null) => {
      const client = get().client
      get().clearGitOpError?.(workspaceScopeId)
      try {
        const res = await client.command({
          op: 'create_managed_worktree', workspace_scope_id: workspaceScopeId,
          branch_name: branchName, base_ref: baseRef, account_scope: null,
        })
        if (get().client !== client || res.op !== 'worktree_created') return null
        set((s) => ({
          worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: [...(s.worktreesByScope[workspaceScopeId] ?? []), res.worktree] },
          worktreeReclaimNotice: null,
        }) as Partial<T>)
        get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeCreatedToast', { branch: res.worktree.branch_name }) })
        return res.worktree
      } catch (err) {
        if (get().client === client) recordWorktreeWriteErr(workspaceScopeId, 'create_managed_worktree', err)
        return null
      }
    },

    switchWorktreeBranch: async (worktreeId, workspaceScopeId, branchName) => {
      const client = get().client
      get().clearGitOpError?.(workspaceScopeId)
      try {
        const res = await client.command({ op: 'switch_worktree_branch', worktree_id: worktreeId, branch_name: branchName })
        if (get().client !== client || res.op !== 'worktree_switched') return null
        const prevWorktrees = get().worktreesByScope[workspaceScopeId] ?? []
        const prevHeadOid = selectActiveWorktreeHeadOid(prevWorktrees)
        const nextWorktrees = prevWorktrees.map((w) => (w.worktree_id === worktreeId ? res.worktree : w))
        const isCurrentCheckout = res.worktree.is_current ?? prevWorktrees[0]?.worktree_id === worktreeId
        const nextHeadOid = isCurrentCheckout
          ? selectActiveWorktreeHeadOid(nextWorktrees, res.worktree.branch_name)
          : selectActiveWorktreeHeadOid(nextWorktrees)
        set((s) => {
          const patch: Partial<T> = {
            worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: nextWorktrees },
          } as Partial<T>
          if (isCurrentCheckout && res.worktree.branch_name) {
            const bucket = s.gitSearchByScope?.[workspaceScopeId]
            if (bucket?.gitStatus) {
              patch.gitSearchByScope = {
                ...s.gitSearchByScope,
                [workspaceScopeId]: {
                  ...bucket,
                  gitStatus: { ...bucket.gitStatus, branch: res.worktree.branch_name },
                },
              } as T['gitSearchByScope']
            }
            const ideStatus = s.ideGitStatusByScope?.[workspaceScopeId]
            if (ideStatus) {
              patch.ideGitStatusByScope = {
                ...s.ideGitStatusByScope,
                [workspaceScopeId]: { ...ideStatus, branch: res.worktree.branch_name },
              } as T['ideGitStatusByScope']
            }
          }
          return patch
        })
        if (isCurrentCheckout && nextHeadOid && prevHeadOid && nextHeadOid !== prevHeadOid) {
          const remote = get().gitRemoteByScope[workspaceScopeId]
          const repoSlug = remote ? `${remote.owner}/${remote.repo}` : null
          get().invalidateGitHubCheckState(workspaceScopeId, nextHeadOid, repoSlug)
        } else if (isCurrentCheckout && nextHeadOid && !prevHeadOid) {
          set((s) => ({ githubHeadShaByScope: { ...s.githubHeadShaByScope, [workspaceScopeId]: nextHeadOid } }) as Partial<T>)
        }
        get().pushToast({ tone: 'ok', text: i18n.t('git.worktreeSwitchedToast', { branch: res.worktree.branch_name }) })
        const host = get()
        await Promise.allSettled([
          host.refreshGitWorkingStatus?.(workspaceScopeId),
          host.listGitBranches?.(workspaceScopeId),
          host.loadGitCommitLog?.(workspaceScopeId, { limit: 15 }),
        ])
        if (isCurrentCheckout) {
          await host.reconcileIdeTabsForCheckout?.(
            workspaceScopeId,
            computeWorkspaceCheckoutSig(workspaceScopeId, get()),
            { reason: 'branch_changed', force: true },
          )
        }
        return res.worktree
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          recordWorktreeWriteErr(workspaceScopeId, 'switch_worktree_branch', pe, formatBranchSwitchError(pe, branchName))
        }
        return null
      }
    },

    selectActiveWorktree: async (workspaceScopeId, worktreeId) => {
      if (get().selectingWorktreeId) return null
      const client = get().client
      get().clearGitOpError?.(workspaceScopeId)
      set({ selectingWorktreeId: worktreeId } as Partial<T>)
      try {
        const res = await client.command({
          op: 'select_active_worktree',
          workspace_scope_id: workspaceScopeId,
          worktree_id: worktreeId,
        })
        if (get().client !== client || res.op !== 'active_worktree_selected') return null
        const selected = res.worktree
        const prevWorktrees = get().worktreesByScope[workspaceScopeId] ?? []
        const prevHeadOid = selectActiveWorktreeHeadOid(prevWorktrees)
        const hasMatch = prevWorktrees.some((w) => w.worktree_id === selected.worktree_id)
        const nextWorktrees = hasMatch
          ? prevWorktrees.map((w) =>
              w.worktree_id === selected.worktree_id
                ? { ...selected, is_current: true }
                : { ...w, is_current: false },
            )
          : [{ ...selected, is_current: true }, ...prevWorktrees.map((w) => ({ ...w, is_current: false }))]
        set((s) => {
          const patch: Partial<T> = {
            worktreesByScope: { ...s.worktreesByScope, [workspaceScopeId]: nextWorktrees },
          } as Partial<T>
          if (selected.branch_name) {
            const bucket = s.gitSearchByScope?.[workspaceScopeId]
            if (bucket?.gitStatus) {
              patch.gitSearchByScope = {
                ...s.gitSearchByScope,
                [workspaceScopeId]: {
                  ...bucket,
                  gitStatus: { ...bucket.gitStatus, branch: selected.branch_name },
                },
              } as T['gitSearchByScope']
            }
            const ideStatus = s.ideGitStatusByScope?.[workspaceScopeId]
            if (ideStatus) {
              patch.ideGitStatusByScope = {
                ...s.ideGitStatusByScope,
                [workspaceScopeId]: { ...ideStatus, branch: selected.branch_name },
              } as T['ideGitStatusByScope']
            }
          }
          return patch
        })
        const nextHeadOid = selected.head_oid?.trim() || selectActiveWorktreeHeadOid(nextWorktrees, selected.branch_name)
        if (nextHeadOid && prevHeadOid && nextHeadOid !== prevHeadOid) {
          const remote = get().gitRemoteByScope[workspaceScopeId]
          const repoSlug = remote ? `${remote.owner}/${remote.repo}` : null
          get().invalidateGitHubCheckState(workspaceScopeId, nextHeadOid, repoSlug)
        } else if (nextHeadOid && !prevHeadOid) {
          set((s) => ({ githubHeadShaByScope: { ...s.githubHeadShaByScope, [workspaceScopeId]: nextHeadOid } }) as Partial<T>)
        }

        const host = get()
        if (host.onLinkedWorktreeBound) {
          await host.onLinkedWorktreeBound(workspaceScopeId)
        } else {
          await Promise.allSettled([
            host.refreshWorktrees(workspaceScopeId),
            host.refreshGitWorkingStatus?.(workspaceScopeId),
          ])
          await host.reconcileIdeTabsForCheckout?.(
            workspaceScopeId,
            computeWorkspaceCheckoutSig(workspaceScopeId, get()),
            { reason: 'worktree_changed', force: true },
          )
        }
        if (get().client !== client) return selected
        await Promise.allSettled([
          get().listGitBranches?.(workspaceScopeId),
          get().loadGitCommitLog?.(workspaceScopeId, { limit: 15 }),
        ])
        if (get().client !== client) return selected
        get().bumpWorkspaceTreeVersion?.(workspaceScopeId)
        void get().refreshSkills?.(null, null)
        get().pushToast({
          tone: 'ok',
          text: i18n.t('git.worktreeActiveSwitchedToast', { branch: selected.branch_name }),
        })
        return selected
      } catch (err) {
        if (get().client === client) {
          recordWorktreeWriteErr(workspaceScopeId, 'select_active_worktree', err)
        }
        return null
      } finally {
        if (get().client === client && get().selectingWorktreeId === worktreeId) {
          set({ selectingWorktreeId: null } as Partial<T>)
        }
      }
    },

    reclaimManagedWorktree: async (worktreeId, workspaceScopeId, stage) => {
      const client = get().client
      get().clearGitOpError?.(workspaceScopeId)
      if (stage !== undefined) {
        try {
          const res = await client.command({ op: 'reclaim_managed_worktree', worktree_id: worktreeId, stage })
          if (get().client !== client || res.op !== 'worktree_reclaimed') return null
          set({ worktreeReclaimNotice: { workspaceScopeId, worktreeId, outcome: res.outcome } } as Partial<T>)
          if (res.outcome.kind === 'transitioned') await get().refreshWorktrees(workspaceScopeId)
          return res.outcome
        } catch (err) {
          if (get().client === client) recordWorktreeWriteErr(workspaceScopeId, 'reclaim_managed_worktree', err)
          return null
        }
      }
      if (get().reclaimingWorktreeIds[worktreeId]) return null
      set((s) => ({ reclaimingWorktreeIds: { ...s.reclaimingWorktreeIds, [worktreeId]: true } }) as Partial<T>)
      try {
        const wt = (get().worktreesByScope[workspaceScopeId] ?? []).find((w) => w.worktree_id === worktreeId)
        const kind = wt?.lifecycle.kind ?? 'active'
        if (kind === 'reaped' && wt) {
          await get().refreshWorktrees(workspaceScopeId)
          return get().client === client ? { kind: 'transitioned', lifecycle: wt.lifecycle } : null
        }
        const stages: WorktreeReclaimStage[] =
          kind === 'active' ? ['begin_quiesce', 'tombstone_to_trash', 'complete_reap']
            : kind === 'quiescing' ? ['tombstone_to_trash', 'complete_reap']
              : kind === 'tombstoned_in_trash' ? ['complete_reap'] : []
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
              anyTransitioned = true; lastOutcome = res.outcome
              if (res.outcome.lifecycle.kind === 'reaped') break
            } else {
              if (anyTransitioned) await get().refreshWorktrees(workspaceScopeId)
              return null
            }
          } catch (err) {
            if (get().client !== client) return null
            recordWorktreeWriteErr(workspaceScopeId, 'reclaim_managed_worktree', err)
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
      const seq = (remoteSeqByScope.get(workspaceScopeId) ?? 0) + 1
      remoteSeqByScope.set(workspaceScopeId, seq)
      try {
        const res = await client.query({ op: 'resolve_workspace_git_remote', workspace_scope_id: workspaceScopeId })
        if (get().client !== client || remoteSeqByScope.get(workspaceScopeId) !== seq) return null
        if (res.op === 'workspace_git_remote' && res.workspace_scope_id === workspaceScopeId) {
          const remote = res.remote ?? null
          set((s) => ({
            gitRemoteByScope: { ...s.gitRemoteByScope, [workspaceScopeId]: remote },
            gitRemoteLoadedByScope: { ...s.gitRemoteLoadedByScope, [workspaceScopeId]: true },
            ...(remote === null ? { githubSummaryByScope: { ...s.githubSummaryByScope, [workspaceScopeId]: null } } : {}),
          }) as Partial<T>)
          return remote
        }
        return null
      } catch (err) {
        if (get().client !== client || remoteSeqByScope.get(workspaceScopeId) !== seq) return null
        set((s) => ({ gitRemoteLoadedByScope: { ...s.gitRemoteLoadedByScope, [workspaceScopeId]: true } }) as Partial<T>)
        const pe = normalizeProtocolError(err)
        if (pe.code !== 'user_cancelled') deps.pushErrorToast(pe)
        return null
      }
    },

    invalidateGitHubCheckState: (workspaceScopeId, nextHeadSha, repository = null) => {
      if (repository) {
        const prefix = `${repository}:`
        for (const k of [...checkLogSeqByRunId.keys()]) {
          if (k.startsWith(prefix)) checkLogSeqByRunId.delete(k)
        }
      } else {
        checkLogSeqByRunId.clear()
      }
      set((s) => {
        const prefix = repository ? `${repository}:` : null
        const nextLogs: Record<string, GitHubFailedCheckLogState> = {}
        const nextErrors: Record<string, string | null> = {}
        const nextLoading: Record<string, boolean> = {}
        for (const [k, v] of Object.entries(s.githubFailedCheckLogsByRunId)) {
          if (repository && v.repository !== repository) nextLogs[k] = v
        }
        if (prefix) {
          for (const [k, v] of Object.entries(s.githubCheckLogErrorByRunId)) {
            if (!k.startsWith(prefix)) nextErrors[k] = v
          }
          for (const [k, v] of Object.entries(s.githubCheckLogLoadingByRunId)) {
            if (!k.startsWith(prefix)) nextLoading[k] = v
          }
        }
        const nextWatch: Record<string, GitHubPrWatchState> = {}
        for (const [k, w] of Object.entries(s.githubPrWatchByKey)) {
          if ((!repository || w.repository === repository) && w.headSha !== nextHeadSha) {
            nextWatch[k] = { ...w, attemptsUsed: 0, headSha: nextHeadSha }
          } else {
            nextWatch[k] = w
          }
        }
        const prevSummary = s.githubSummaryByScope[workspaceScopeId]
        return {
          githubHeadShaByScope: { ...s.githubHeadShaByScope, [workspaceScopeId]: nextHeadSha },
          githubFailedCheckLogsByRunId: nextLogs,
          githubCheckLogErrorByRunId: nextErrors,
          githubCheckLogLoadingByRunId: nextLoading,
          githubPrWatchByKey: nextWatch,
          ...(prevSummary ? { githubSummaryByScope: { ...s.githubSummaryByScope, [workspaceScopeId]: { ...prevSummary, check_runs: [] } } } : {}),
        } as Partial<T>
      })
    },

    fetchGitHubSummary: async (
      workspaceScopeId, repository,
      query = { kind: 'pull_requests', page: 1 }, priority = 'user_initiated', headSha = null,
    ) => {
      if (!repository.trim()) return null
      const client = get().client
      const seqKey = `${workspaceScopeId}:${query.kind}`
      const seq = (summarySeqByScopeKind.get(seqKey) ?? 0) + 1
      summarySeqByScopeKind.set(seqKey, seq)
      bumpPending(client, 1)
      set({ githubLoading: true } as Partial<T>)
      try {
        const accountScope = deriveAccountScope(get().gitRemoteByScope[workspaceScopeId], repository)
        const res = await client.query({ op: 'fetch_git_hub_summary', account_scope: accountScope, repository, query, priority })
        if (get().client !== client || summarySeqByScopeKind.get(seqKey) !== seq) return null
        if (res.op === 'git_hub_summary') {
          const prevHeadSha = get().githubHeadShaByScope[workspaceScopeId]
          const observedSha =
            headSha ??
            (query.kind === 'check_runs' ? query.commit_oid : null) ??
            selectActiveWorktreeHeadOid(get().worktreesByScope[workspaceScopeId] ?? [])
          const headChanged = Boolean(observedSha && prevHeadSha && observedSha !== prevHeadSha)
          if (headChanged) {
            get().invalidateGitHubCheckState(workspaceScopeId, observedSha, repository)
          }
          let mergedSummary = res.summary
          set((s) => {
            const prev = !headChanged ? s.githubSummaryByScope[workspaceScopeId] : null
            const sameRepo = Boolean(prev && prev.repository === res.summary.repository)
            mergedSummary = sameRepo && prev
              ? {
                  ...res.summary,
                  pull_requests:
                    query.kind === 'check_runs' && res.summary.pull_requests.length === 0
                      ? prev.pull_requests : res.summary.pull_requests,
                  check_runs:
                    query.kind === 'pull_requests' && res.summary.check_runs.length === 0
                      ? prev.check_runs : res.summary.check_runs,
                  quota: res.summary.quota ?? prev.quota,
                }
              : res.summary
            return {
              githubHeadShaByScope: observedSha ? { ...s.githubHeadShaByScope, [workspaceScopeId]: observedSha } : s.githubHeadShaByScope,
              githubSummaryByScope: { ...s.githubSummaryByScope, [workspaceScopeId]: mergedSummary },
            } as Partial<T>
          })
          return mergedSummary
        }
        return null
      } catch (err) {
        if (get().client !== client || summarySeqByScopeKind.get(seqKey) !== seq) return null
        const pe = normalizeProtocolError(err)
        if (pe.code !== 'user_cancelled') deps.pushErrorToast(pe)
        return null
      } finally {
        const remaining = bumpPending(client, -1)
        if (get().client === client) set({ githubLoading: remaining > 0 } as Partial<T>)
      }
    },

    createGitHubPullRequest: async ({ workspaceScopeId, worktreeId, title, body, baseBranch, draft = false, demoApproved = false }) => {
      const client = get().client
      const lockKey = `${workspaceScopeId}:${worktreeId}`
      if (get().githubCreatingPrByWorktree[lockKey]) return { ok: false, error: i18n.t('git.prCreateInFlight') }
      if (client.mode === 'tauri' && !client.nativeCommand) return { ok: false, error: i18n.t('git.prApprovalRequired') }
      if (client.mode === 'demo' && !demoApproved) return { ok: false, error: i18n.t('git.prApprovalRequired') }

      set((s) => ({ githubCreatingPrByWorktree: { ...s.githubCreatingPrByWorktree, [lockKey]: true } }) as Partial<T>)
      try {
        const payload = {
          op: 'create_git_hub_pull_request' as const,
          workspace_scope_id: workspaceScopeId, worktree_id: worktreeId,
          title: title.trim(), body, base_branch: baseBranch.trim(), draft, host_approval_receipt_id: null,
        }
        const res = client.mode === 'tauri'
          ? await client.nativeCommand!(payload)
          : client.nativeCommand ? await client.nativeCommand(payload) : await client.command(payload)
        if (get().client !== client) return { ok: false, error: i18n.t('git.prStaleScope') }
        if (res.op === 'git_hub_pull_request_created') {
          get().pushToast({ tone: 'ok', text: i18n.t('git.prCreatedToast', { number: res.pr_number, repo: res.repository }) })
          return { ok: true, pr: { repository: res.repository, prNumber: res.pr_number, url: res.url, headRef: res.head_ref, baseRef: res.base_ref, draft: res.draft } }
        }
        return { ok: false, error: i18n.t('git.prCreateFailed') }
      } catch (err) {
        if (get().client !== client) return { ok: false, error: i18n.t('git.prStaleScope') }
        const error = normalizeProtocolError(err)
        if (error.code === 'user_cancelled') {
          return { ok: false, error: '', cancelled: true }
        }
        deps.pushErrorToast(error)
        return { ok: false, error: formatProtocolErrorMessage(error) }
      } finally {
        if (get().client === client) {
          set((s) => {
            const next = { ...s.githubCreatingPrByWorktree }
            delete next[lockKey]
            return { githubCreatingPrByWorktree: next } as Partial<T>
          })
        }
      }
    },

    fetchGitHubFailedCheckLogs: async ({ workspaceScopeId, repository, runId, maxBytes = MAX_GITHUB_CHECK_LOG_BYTES, headSha = null, accountScope }) => {
      const client = get().client
      const key = checkLogCacheKey(repository, runId)
      const seq = (checkLogSeqByRunId.get(key) ?? 0) + 1
      checkLogSeqByRunId.set(key, seq)
      const clampedMax = Math.max(1, Math.min(maxBytes ?? MAX_GITHUB_CHECK_LOG_BYTES, MAX_GITHUB_CHECK_LOG_BYTES))
      set((s) => ({
        githubCheckLogLoadingByRunId: { ...s.githubCheckLogLoadingByRunId, [key]: true },
        githubCheckLogErrorByRunId: { ...s.githubCheckLogErrorByRunId, [key]: null },
      }) as Partial<T>)
      try {
        const resolvedScope = accountScope ?? deriveAccountScope(get().gitRemoteByScope[workspaceScopeId], repository)
        const res = await client.query({
          op: 'fetch_git_hub_failed_check_logs', account_scope: resolvedScope,
          repository, run_id: runId, max_bytes: clampedMax,
        })
        if (get().client !== client || checkLogSeqByRunId.get(key) !== seq) return null
        if (res.op === 'git_hub_failed_check_logs') {
          const entry: GitHubFailedCheckLogState = {
            runId: res.run_id, repository: res.repository,
            headSha: headSha ?? get().githubHeadShaByScope[workspaceScopeId] ?? null,
            logExcerpt: res.log_excerpt, truncated: res.truncated, redacted: res.redacted, fetchedAtMs: res.fetched_at_ms,
          }
          set((s) => ({
            githubFailedCheckLogsByRunId: { ...s.githubFailedCheckLogsByRunId, [key]: entry },
            githubCheckLogLoadingByRunId: { ...s.githubCheckLogLoadingByRunId, [key]: false },
            githubCheckLogErrorByRunId: { ...s.githubCheckLogErrorByRunId, [key]: null },
          }) as Partial<T>)
          return entry
        }
        set((s) => ({ githubCheckLogLoadingByRunId: { ...s.githubCheckLogLoadingByRunId, [key]: false } }) as Partial<T>)
        return null
      } catch (err) {
        if (get().client !== client || checkLogSeqByRunId.get(key) !== seq) return null
        const error = normalizeProtocolError(err)
        set((s) => ({
          githubCheckLogLoadingByRunId: { ...s.githubCheckLogLoadingByRunId, [key]: false },
          githubCheckLogErrorByRunId: { ...s.githubCheckLogErrorByRunId, [key]: formatProtocolErrorMessage(error) },
        }) as Partial<T>)
        return null
      }
    },

    watchGitHubPullRequest: async ({ sessionId, workspaceScopeId, repository, prNumber, autoFixMaxAttempts = MAX_GITHUB_AUTO_FIX_ATTEMPTS, headSha = null, accountScope }) => {
      const client = get().client
      const key = `${repository}#${prNumber}`
      if (get().githubWatchPendingByKey[key]) return null
      const clampedAttempts = Math.max(0, Math.min(MAX_GITHUB_AUTO_FIX_ATTEMPTS, Math.floor(autoFixMaxAttempts)))
      const prevWatch = get().githubPrWatchByKey[key]
      get().clearGitOpError?.(workspaceScopeId)
      set((s) => ({ githubWatchPendingByKey: { ...s.githubWatchPendingByKey, [key]: true } }) as Partial<T>)
      try {
        const resolvedScope = accountScope ?? deriveAccountScope(get().gitRemoteByScope[workspaceScopeId], repository)
        const res = await client.command({
          op: 'watch_git_hub_pull_request', session_id: sessionId, account_scope: resolvedScope,
          repository, pr_number: prNumber, auto_fix_max_attempts: clampedAttempts,
        })
        if (get().client !== client || res.op !== 'git_hub_pull_request_watched') return null
        const boundSha = headSha ?? get().githubHeadShaByScope[workspaceScopeId] ?? null
        const watch: GitHubPrWatchState = {
          repository: res.repository, prNumber: res.pr_number, autoFixMaxAttempts: res.auto_fix_max_attempts,
          attemptsUsed: prevWatch && prevWatch.headSha === boundSha ? prevWatch.attemptsUsed : 0,
          headSha: boundSha, watchGeneration: res.watch_generation, watchedAtMs: res.watched_at_ms,
        }
        set((s) => ({ githubPrWatchByKey: { ...s.githubPrWatchByKey, [key]: watch } }) as Partial<T>)
        return watch
      } catch (err) {
        if (get().client !== client) return null
        set((s) => {
          const next = { ...s.githubPrWatchByKey }
          if (prevWatch) next[key] = prevWatch
          else delete next[key]
          return { githubPrWatchByKey: next } as Partial<T>
        })
        recordWorktreeWriteErr(workspaceScopeId, 'watch_git_hub_pull_request', err)
        return null
      } finally {
        if (get().client === client) {
          set((s) => {
            const next = { ...s.githubWatchPendingByKey }
            delete next[key]
            return { githubWatchPendingByKey: next } as Partial<T>
          })
        }
      }
    },

    prepareScmHookPlan: async (worktreeId, action, hooksEnabledByUser = true) => {
      const client = get().client
      const scopeId = findScopeIdByWorktreeId(worktreeId)
      if (scopeId) get().clearGitOpError?.(scopeId)
      try {
        const res = await client.command({ op: 'prepare_scm_hook_plan', worktree_id: worktreeId, action, hooks_enabled_by_user: hooksEnabledByUser })
        if (get().client !== client || res.op !== 'scm_hook_plan_prepared') return null
        set({ pendingHookPlan: res.plan, lastHookOutcome: null } as Partial<T>)
        return res.plan
      } catch (err) {
        if (get().client === client) {
          recordWorktreeWriteErr(findScopeIdByWorktreeId(worktreeId) ?? scopeId, 'prepare_scm_hook_plan', err)
        }
        return null
      }
    },

    executeApprovedScmHook: async (plan) => {
      const state = get()
      const client = state.client
      const scopeId = findScopeIdByWorktreeId(plan.worktree_id)
      if (scopeId) get().clearGitOpError?.(scopeId)
      try {
        if (client.mode === 'tauri') {
          const entry = state.needsYouEntries.find(
            (e) => e.detail.kind === 'hook_approval' && e.detail.summary.plan_id === plan.plan_id,
          )
          if (!entry) {
            const msg = i18n.t('needsYou.missingAuthoritativeEntry')
            if (scopeId) {
              get().setGitOpError?.(scopeId, { op: 'execute_approved_scm_hook', message: msg, code: 'not_found', surface: 'worktree' })
            }
            get().pushToast({ tone: 'err', text: msg })
            return null
          }
          const status = await state.resolveNeedsYou(entry, { kind: 'approve' }, null)
          if (get().client !== client || status !== 'resolved') return null
          const outcome: HookExecutionOutcome = { kind: 'executed_approved', plan_id: plan.plan_id, combined_digest: plan.combined_digest }
          set({ pendingHookPlan: null, lastHookOutcome: outcome } as Partial<T>)
          return outcome
        }
        const res = await client.command({
          op: 'execute_approved_scm_hook', plan_id: plan.plan_id, worktree_id: plan.worktree_id,
          expected_combined_digest: plan.combined_digest, verified_identities: plan.hooks.map((h) => h.identity),
          hooks_enabled_by_user: plan.hooks_enabled_by_user,
        })
        if (get().client !== client || res.op !== 'scm_hook_executed') return null
        set({ pendingHookPlan: null, lastHookOutcome: res.outcome } as Partial<T>)
        const ok = res.outcome.kind === 'executed_approved' || res.outcome.kind === 'executed_with_hooks_disabled'
        if (!ok && scopeId) {
          get().setGitOpError?.(scopeId, {
            op: 'execute_approved_scm_hook',
            message: i18n.t('git.hookRejectedToast'),
            code: 'conflict',
            surface: 'worktree',
          })
        }
        get().pushToast({ tone: ok ? 'ok' : 'err', text: ok ? i18n.t('git.hookExecutedToast') : i18n.t('git.hookRejectedToast') })
        return res.outcome
      } catch (err) {
        if (get().client === client) {
          recordWorktreeWriteErr(findScopeIdByWorktreeId(plan.worktree_id) ?? scopeId, 'execute_approved_scm_hook', err)
        }
        return null
      }
    },

    clearPendingHookPlan: () => set({ pendingHookPlan: null } as Partial<T>),
  }
}
