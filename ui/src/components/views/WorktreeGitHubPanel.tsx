// D16/D18 + P0-8 Git Worktree, GitHub PR/CI Summary & Fail-Closed SCM Hook Approval Panel (<= 520L).
// Progressive disclosure iron law: ONLY rendered when `workspace.kind === 'git_repo'`;
// 100% hidden for `unbound` and plain `directory` workspaces.
// Zero hardcoded org names: resolves authoritative remote via `resolve_workspace_git_remote`.
import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, Link2, X } from 'lucide-react'
import type {
  WorkspaceScope,
  WorktreeReclaimOutcome,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { selectGitSearchBucket, validateGitBranchName } from '@/stores/gitSearchSlice'
import { EMPTY_WORKSPACE_SETS, selectPrimaryWorkspaceSet } from '@/stores/workspaceWorkbenchSlice'
import { selectActiveWorktreeHeadOid } from '@/stores/worktreeGitHubSlice'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import { GitHubSummarySection } from '@/components/views/GitHubSummarySection'
import { GitHubCreatePrDialog } from '@/components/views/GitHubCreatePrDialog'
import { SourceControlPanel } from '@/components/views/SourceControlPanel'

function formatReclaimNotice(
  outcome: WorktreeReclaimOutcome,
  t: (k: string, opts?: Record<string, unknown>) => string,
): string | null {
  switch (outcome.kind) {
    case 'transitioned':
      return null
    case 'rejected_shared_checkout':
      return t('git.reclaimBlockedShared')
    case 'rejected_active_turns':
      return outcome.active_turns === 1
        ? t('git.reclaimBlockedActiveTurnsOne', { count: outcome.active_turns })
        : t('git.reclaimBlockedActiveTurns', { count: outcome.active_turns })
    case 'rejected_gates_failed':
      return outcome.failures.length === 1
        ? t('git.reclaimBlockedGatesOne', { count: outcome.failures.length })
        : t('git.reclaimBlockedGates', { count: outcome.failures.length })
    case 'cross_volume_rename_blocked':
      return t('git.reclaimBlockedCrossVolume')
    case 'outcome_unknown':
      return t('git.reclaimOutcomeUnknown')
  }
}

/** Shared accessible confirmation dialog displaying exact hook script paths & full SHA-256 digests before execution. */
export function ScmHookApprovalDialog() {
  const { t } = useTranslation()
  const pendingHookPlan = useAppStore((s) => s.pendingHookPlan)
  const executeApprovedScmHook = useAppStore((s) => s.executeApprovedScmHook)
  const clearPendingHookPlan = useAppStore((s) => s.clearPendingHookPlan)
  const [executing, setExecuting] = useState(false)

  return (
    <Dialog open={pendingHookPlan !== null} onOpenChange={(o) => { if (!o) clearPendingHookPlan() }}>
      <DialogContent
        data-slot="scm-hook-confirm-dialog"
        className="w-[min(560px,calc(100vw-32px))] max-h-[85vh] overflow-y-auto"
      >
        {pendingHookPlan && (
          <>
            <DialogHeader>
              <DialogIcon tone="warn">
                <Icon name="shield" size={16} />
              </DialogIcon>
              <div className="min-w-0 flex-1">
                <DialogTitle>{t('git.hookDialogTitle')}</DialogTitle>
                <DialogDescription>{t('git.hookDialogDesc')}</DialogDescription>
              </div>
            </DialogHeader>

            <div className="flex flex-col gap-2.5 text-[12px]">
              <div className="rounded-[var(--r-sm)] bg-inset p-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
                <div className="text-[11px] font-medium text-ink-3">{t('git.hookCombinedDigest')}</div>
                <code
                  data-hook-combined-digest
                  className="mt-0.5 block break-all font-mono text-[11.5px] text-ink"
                >
                  {pendingHookPlan.combined_digest}
                </code>
              </div>

              <div className="flex flex-col gap-2" data-slot="scm-hook-file-list">
                {pendingHookPlan.hooks.map((hook, idx) => (
                  <div
                    key={`${hook.relative_label}-${idx}`}
                    data-hook-file-row={hook.relative_label}
                    className="flex flex-col gap-1 rounded-[var(--r-sm)] bg-inset p-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <code data-hook-file-path className="font-mono text-[12px] font-medium text-ink">
                        {hook.relative_label}
                      </code>
                      <Badge variant="line">{hook.kind}</Badge>
                    </div>
                    <p className="text-[11.5px] text-ink-2">{hook.preview_summary}</p>
                    <div className="text-[11px] text-ink-3">{t('git.hookFileSha256')}</div>
                    <code data-hook-file-sha256 className="break-all font-mono text-[11px] text-ink-2">
                      {hook.identity.sha256}
                    </code>
                  </div>
                ))}
              </div>
            </div>

            <DialogFooter>
              <Button size="sm" variant="ghost" data-hook-cancel-btn disabled={executing} onClick={clearPendingHookPlan}>
                {t('common.cancel')}
              </Button>
              <Button
                size="sm"
                variant="primary"
                data-hook-approve-btn
                loading={executing}
                onClick={async () => {
                  setExecuting(true)
                  try {
                    await executeApprovedScmHook(pendingHookPlan)
                  } finally {
                    setExecuting(false)
                  }
                }}
              >
                <Icon name="shield" size={13} />
                {t('git.hookApproveRun')}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  )
}

export function WorktreeGitHubPanel({
  workspace,
  compact = false,
  onOpenSidecarGit,
}: {
  workspace: WorkspaceScope
  compact?: boolean
  onOpenSidecarGit?: () => void
}) {
  const { t } = useTranslation()
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const selectingWorktreeId = useAppStore((s) => s.selectingWorktreeId)
  const reclaimingWorktreeIds = useAppStore((s) => s.reclaimingWorktreeIds)
  const worktreeReclaimNotice = useAppStore((s) => s.worktreeReclaimNotice)
  const gitRemoteByScope = useAppStore((s) => s.gitRemoteByScope)
  const gitRemoteLoadedByScope = useAppStore((s) => s.gitRemoteLoadedByScope)
  const githubHeadShaByScope = useAppStore((s) => s.githubHeadShaByScope)
  const workspaceSets = useAppStore((s) => s.workspaceSets ?? EMPTY_WORKSPACE_SETS)
  const setActiveView = useAppStore((s) => s.setActiveView)

  const refreshWorktrees = useAppStore((s) => s.refreshWorktrees)
  const createManagedWorktree = useAppStore((s) => s.createManagedWorktree)
  const switchWorktreeBranch = useAppStore((s) => s.switchWorktreeBranch)
  const selectActiveWorktree = useAppStore((s) => s.selectActiveWorktree)
  const reclaimManagedWorktree = useAppStore((s) => s.reclaimManagedWorktree)
  const clearWorktreeReclaimNotice = useAppStore((s) => s.clearWorktreeReclaimNotice)
  const resolveWorkspaceGitRemote = useAppStore((s) => s.resolveWorkspaceGitRemote)
  const fetchGitHubSummary = useAppStore((s) => s.fetchGitHubSummary)
  const prepareScmHookPlan = useAppStore((s) => s.prepareScmHookPlan)
  const clearGitOpError = useAppStore((s) => s.clearGitOpError)

  const [newBranch, setNewBranch] = useState('')
  const [creatingWorktree, setCreatingWorktree] = useState(false)
  const [switchingId, setSwitchingId] = useState<string | null>(null)
  const [switchSubmittingId, setSwitchSubmittingId] = useState<string | null>(null)
  const [switchBranchDraft, setSwitchBranchDraft] = useState('')
  const [switchValidationError, setSwitchValidationError] = useState<string | null>(null)
  const [prDialogOpen, setPrDialogOpen] = useState(false)
  const mountedRef = useRef(true)
  const prLoadSeqRef = useRef(0)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const gitWorkspace = workspace.kind === 'git_repo' ? workspace : null
  const scopeId = gitWorkspace?.scope_id ?? null
  const resolvedRemote = scopeId ? (gitRemoteByScope[scopeId] ?? null) : null
  const remoteLoaded = scopeId ? Boolean(gitRemoteLoadedByScope[scopeId]) : false
  const repoSlug = resolvedRemote ? `${resolvedRemote.owner}/${resolvedRemote.repo}` : null
  const activeHeadSha = scopeId ? (githubHeadShaByScope[scopeId] ?? null) : null

  // Reset local drafts & PR dialog open state whenever workspace scope changes.
  const [syncedScopeId, setSyncedScopeId] = useState<string | null>(scopeId)
  if (scopeId !== syncedScopeId) {
    setSyncedScopeId(scopeId)
    setSwitchingId(null)
    setSwitchBranchDraft('')
    setSwitchValidationError(null)
    setNewBranch('')
    setPrDialogOpen(false)
  }

  // Real hex-daemon returns check_runs: [] for pull_requests and pull_requests: [] for check_runs,
  // so fetch both concurrently whenever an active commit_oid is available.
  const fetchGitHubDualSummary = useCallback(
    (targetScopeId: string, slug: string, commitOid: string | null) => {
      const tasks: Promise<unknown>[] = [
        fetchGitHubSummary(targetScopeId, slug, { kind: 'pull_requests', page: 1 }, 'user_initiated', commitOid),
      ]
      if (commitOid?.trim()) {
        tasks.push(
          fetchGitHubSummary(
            targetScopeId,
            slug,
            { kind: 'check_runs', commit_oid: commitOid.trim(), page: 1 },
            'user_initiated',
            commitOid.trim(),
          ),
        )
      }
      return Promise.all(tasks)
    },
    [fetchGitHubSummary],
  )

  useEffect(() => {
    const notice = useAppStore.getState().worktreeReclaimNotice
    if (notice && notice.workspaceScopeId !== scopeId) {
      clearWorktreeReclaimNotice()
    }
    if (!scopeId) return

    const capturedClient = useAppStore.getState().client
    const seq = ++prLoadSeqRef.current
    void (async () => {
      const [wts, remote] = await Promise.all([
        refreshWorktrees(scopeId),
        resolveWorkspaceGitRemote(scopeId),
      ])
      if (!mountedRef.current || prLoadSeqRef.current !== seq || useAppStore.getState().client !== capturedClient) {
        return
      }
      if (remote) {
        const slug = `${remote.owner}/${remote.repo}`
        const commitOid = selectActiveWorktreeHeadOid(wts, gitWorkspace?.branch)
        await fetchGitHubDualSummary(scopeId, slug, commitOid)
      }
    })()
  }, [
    scopeId,
    gitWorkspace?.branch,
    refreshWorktrees,
    resolveWorkspaceGitRemote,
    fetchGitHubDualSummary,
    clearWorktreeReclaimNotice,
  ])

  // Hard progressive-disclosure guard: 100% hidden when workspace is not a Git repo!
  if (!gitWorkspace || !scopeId) {
    return null
  }

  const gitBucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const worktreeError = gitBucket.gitOpError?.surface === 'worktree' ? gitBucket.gitOpError : null
  const worktrees: WorktreeSummary[] = worktreesByScope[scopeId] ?? []
  const activeWorkspaceSet = selectPrimaryWorkspaceSet(workspaceSets, scopeId)
  const linkedRoots = activeWorkspaceSet?.linked_roots ?? []
  const activeWorktrees = worktrees.filter((w) => w.lifecycle.kind === 'active')
  const scopedReclaimNotice =
    worktreeReclaimNotice && worktreeReclaimNotice.workspaceScopeId === scopeId
      ? worktreeReclaimNotice
      : null
  const reclaimText = scopedReclaimNotice ? formatReclaimNotice(scopedReclaimNotice.outcome, t) : null
  const primaryWorktree = worktrees[0] ?? null
  const canCreatePr = Boolean(resolvedRemote && activeWorktrees.length > 0)
  const effectiveCommitOid = activeHeadSha ?? selectActiveWorktreeHeadOid(worktrees, gitWorkspace.branch)

  const handleManualGitHubRefresh = () => {
    if (!repoSlug) return
    void fetchGitHubDualSummary(scopeId, repoSlug, effectiveCommitOid)
  }

  return (
    <div
      data-slot="git-worktree-github-panel"
      data-git-scope={scopeId}
      className={compact ? 'flex flex-col gap-3 border-t border-line-soft pt-2.5' : 'flex flex-col gap-4'}
    >
      {/* Section 0: Working-Tree Source Control (P1-1) */}
      <SourceControlPanel workspace={gitWorkspace} compact={compact} />

      {/* Section 0.5: D9.4 Active Multi-Repo WorkspaceSet (non-compact right Git panel) */}
      {!compact && activeWorkspaceSet && (
        <section
          data-slot="git-workspace-set-section"
          className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-1.5 text-[12px] font-medium text-ink">
              <Link2 className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
              <span className="truncate">{activeWorkspaceSet.display_name}</span>
            </div>
            <Button
              size="xs"
              variant="ghost"
              data-git-workspace-set-manage-btn
              onClick={() => setActiveView('projects')}
            >
              {t('p2b.workspaceSetManage')}
            </Button>
          </div>
          <div className="flex items-center justify-between gap-2 text-[11px] text-ink-2">
            <span className="min-w-0 truncate font-mono">
              {readableWorkspaceName(gitWorkspace, scopeId)}
            </span>
            <Badge variant="neutral">{t('p2b.workspaceSetPrimaryLabel')}</Badge>
          </div>
          {linkedRoots.length > 0 && (
            <div className="flex flex-col gap-1 border-t border-line-soft/70 pt-1">
              {linkedRoots.map((root) => (
                <div
                  key={`${root.alias}:${root.workspace_scope_id}`}
                  data-git-workspace-set-linked-row={root.alias}
                  className="flex items-center justify-between gap-2 text-[11px] text-ink-2"
                >
                  <span className="min-w-0 truncate font-mono">
                    {root.alias}:// · {root.read_only ? t('p2b.readOnlyShort') : t('p2b.readWriteShort')}
                  </span>
                  {root.display_name && (
                    <span className="shrink-0 truncate text-[10.5px] text-ink-3">{root.display_name}</span>
                  )}
                </div>
              ))}
            </div>
          )}
        </section>
      )}

      {/* Section 1: Git Worktrees */}
      <section className="flex flex-col gap-2" data-slot="git-worktrees-section">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 text-[12px] font-medium text-ink">
            <Icon name="branch" size={13} className="text-ink-2" />
            <span>{t('git.sectionWorktrees')}</span>
          </div>
          {compact && onOpenSidecarGit && (
            <Button size="xs" variant="ghost" data-open-sidecar-git onClick={onOpenSidecarGit}>
              {t('git.openSidecarTab')}
            </Button>
          )}
        </div>

        {worktreeError && (
          <div
            role="alert"
            data-worktree-error-banner=""
            data-worktree-error-code={worktreeError.code ?? undefined}
            data-worktree-error-op={worktreeError.op}
            className="flex items-start justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-2 text-[11.5px] text-ink ring-1 ring-line"
          >
            <div className="flex min-w-0 flex-1 items-start gap-1.5">
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-red-ink" aria-hidden="true" />
              <span className="min-w-0 break-words leading-snug">{worktreeError.message}</span>
            </div>
            <IconButton
              size="sm"
              data-worktree-error-dismiss=""
              label={t('common.dismiss')}
              onClick={() => clearGitOpError(scopeId)}
              className="size-5 shrink-0"
            >
              <X className="size-3" />
            </IconButton>
          </div>
        )}

        <form
          className="flex items-center gap-1.5"
          onSubmit={(e) => {
            e.preventDefault()
            const branch = newBranch.trim()
            if (!branch || creatingWorktree) return
            setCreatingWorktree(true)
            void (async () => {
              try {
                const created = await createManagedWorktree(scopeId, branch, gitWorkspace.branch ?? 'main')
                if (mountedRef.current && created) {
                  setNewBranch('')
                }
              } finally {
                if (mountedRef.current) setCreatingWorktree(false)
              }
            })()
          }}
        >
          <Input
            data-worktree-create-input
            value={newBranch}
            onChange={(e) => setNewBranch(e.target.value)}
            placeholder={t('git.createBranchPlaceholder')}
            aria-label={t('git.createBranchPlaceholder')}
            className="h-7 flex-1 font-mono text-[11.5px]"
          />
          <Button
            size="xs"
            variant="default"
            type="submit"
            disabled={!newBranch.trim() || creatingWorktree}
            loading={creatingWorktree}
            data-worktree-create-btn
          >
            <Icon name="plus" size={12} />
            {t('git.createWorktree')}
          </Button>
        </form>

        <p data-worktree-policy-hint className="text-[11px] leading-relaxed text-ink-3">
          {t('git.worktreePolicyHint')}
        </p>

        {reclaimText && (
          <div
            role="status"
            data-slot="worktree-reclaim-notice"
            className="flex items-start justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-2 text-[11.5px] text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <span className="flex items-start gap-1.5">
              <Icon name="info" size={13} className="mt-0.5 shrink-0" />
              <span>{reclaimText}</span>
            </span>
            <button
              type="button"
              aria-label={t('common.close')}
              onClick={clearWorktreeReclaimNotice}
              className="hx-focus shrink-0 cursor-pointer rounded-[var(--r-xs)] hover:opacity-80"
            >
              <Icon name="close" size={12} />
            </button>
          </div>
        )}

        {worktrees.length === 0 ? (
          <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
            {t('git.worktreesEmpty')}
          </div>
        ) : (
          <div className="flex flex-col gap-1.5">
            {worktrees.map((wt, index) => {
              const isManaged = wt.kind === 'managed_worktree'
              const isPrimary = wt.kind === 'shared_checkout' && wt.is_main !== false
              const isCurrent = wt.is_current ?? (index === 0)
              const isBoundWt = isCurrent || (wt.is_bound != null ? Boolean(wt.is_bound) : wt.kind === 'shared_checkout')
              const canSwitchActive = isBoundWt && !isCurrent
              const switchActiveBlocked =
                Boolean(selectingWorktreeId) || wt.destructive_git_blocked || (wt.active_turn_count ?? 0) > 0
              const canReclaim = isManaged && !isCurrent && !wt.destructive_git_blocked
              const roleLabel = isManaged
                ? t('git.worktreeManaged')
                : isPrimary
                  ? t('git.worktreePrimary')
                  : t('git.worktreeLinked')
              const isSwitching = switchingId === wt.worktree_id
              return (
                <div
                  key={wt.worktree_id}
                  data-worktree-row={wt.worktree_id}
                  data-worktree-kind={wt.kind}
                  data-worktree-role={isManaged ? 'managed' : isPrimary ? 'primary' : 'linked'}
                  data-worktree-current={isCurrent ? 'true' : 'false'}
                  className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                >
                  <div className="flex flex-wrap items-center justify-between gap-1.5">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <Icon name="branch" size={12} className="shrink-0 text-ink-2" />
                      <span className="truncate font-mono text-[12px] font-medium text-ink">{wt.branch_name}</span>
                      <Badge variant="neutral" data-worktree-role-badge={wt.worktree_id}>
                        <Dot tone={isManaged ? 'info' : 'off'} />
                        {roleLabel}
                      </Badge>
                      {isCurrent && (
                        <Badge variant="neutral" data-worktree-current-badge={wt.worktree_id}>
                          <Dot tone="on" />
                          {t('git.worktreeCurrent')}
                        </Badge>
                      )}
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {canSwitchActive && (
                        <Button
                          size="xs"
                          variant="default"
                          data-worktree-select-active-btn={wt.worktree_id}
                          loading={selectingWorktreeId === wt.worktree_id}
                          disabled={switchActiveBlocked}
                          title={
                            wt.destructive_git_blocked || (wt.active_turn_count ?? 0) > 0
                              ? t('git.worktreeSwitchDisabledActiveTurn')
                              : undefined
                          }
                          onClick={() => void selectActiveWorktree(scopeId, wt.worktree_id)}
                        >
                          {t('git.switchWorktree')}
                        </Button>
                      )}
                      <Button
                        size="xs"
                        variant="ghost"
                        data-worktree-switch-trigger={wt.worktree_id}
                        onClick={() => {
                          setSwitchingId(isSwitching ? null : wt.worktree_id)
                          setSwitchBranchDraft(wt.branch_name)
                          setSwitchValidationError(null)
                        }}
                      >
                        {t('git.switchBranch')}
                      </Button>
                      {canReclaim && (
                        <Button
                          size="xs"
                          variant="ghost"
                          className="text-red-ink"
                          data-worktree-reclaim-btn={wt.worktree_id}
                          loading={Boolean(reclaimingWorktreeIds[wt.worktree_id])}
                          disabled={Boolean(reclaimingWorktreeIds[wt.worktree_id])}
                          onClick={() => void reclaimManagedWorktree(wt.worktree_id, scopeId)}
                        >
                          {t('git.reclaimAction')}
                        </Button>
                      )}
                    </div>
                  </div>

                  {isSwitching && (
                    <div className="flex flex-col gap-1 pt-1">
                      <form
                        className="flex items-center gap-1.5"
                        onSubmit={(e) => {
                          e.preventDefault()
                          const validation = validateGitBranchName(switchBranchDraft)
                          if (!validation.ok) {
                            const msg = t(validation.errorKey)
                            setSwitchValidationError(msg)
                            useAppStore.getState().pushToast({ tone: 'err', text: msg })
                            return
                          }
                          const occupiedByOther = worktrees.find(
                            (other) =>
                              other.worktree_id !== wt.worktree_id &&
                              other.lifecycle.kind === 'active' &&
                              other.branch_name === validation.name,
                          )
                          if (occupiedByOther) {
                            const msg = t('git.branchSwitchAlreadyInWorktreeNamed', { branch: validation.name })
                            setSwitchValidationError(msg)
                            useAppStore.getState().pushToast({ tone: 'err', text: msg })
                            return
                          }
                          setSwitchValidationError(null)
                          if (switchSubmittingId === wt.worktree_id) return
                          setSwitchSubmittingId(wt.worktree_id)
                          void (async () => {
                            try {
                              const updated = await switchWorktreeBranch(wt.worktree_id, scopeId, validation.name)
                              if (!mountedRef.current) return
                              if (updated) {
                                setSwitchingId(null)
                                if (repoSlug) {
                                  await fetchGitHubDualSummary(scopeId, repoSlug, updated.head_oid ?? null)
                                }
                              }
                            } finally {
                              if (mountedRef.current) setSwitchSubmittingId(null)
                            }
                          })()
                        }}
                      >
                        <Input
                          data-worktree-switch-input={wt.worktree_id}
                          value={switchBranchDraft}
                          onChange={(e) => {
                            setSwitchBranchDraft(e.target.value)
                            setSwitchValidationError(null)
                          }}
                          placeholder={t('git.switchBranchPlaceholder')}
                          aria-label={t('git.switchBranchPlaceholder')}
                          className="h-7 flex-1 font-mono text-[11.5px]"
                        />
                        <Button
                          size="xs"
                          variant="primary"
                          type="submit"
                          loading={switchSubmittingId === wt.worktree_id}
                          disabled={switchSubmittingId === wt.worktree_id}
                          data-worktree-switch-submit={wt.worktree_id}
                        >
                          {t('common.confirm')}
                        </Button>
                      </form>
                      {switchValidationError && (
                        <p role="alert" data-worktree-switch-error className="text-[11px] text-red-ink">
                          {switchValidationError}
                        </p>
                      )}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </section>

      {/* Section 2: GitHub PRs, 9-state CheckRunConclusion Lamps, Failed Logs & PR Watch */}
      <GitHubSummarySection
        scopeId={scopeId}
        compact={compact}
        resolvedRemote={resolvedRemote}
        remoteLoaded={remoteLoaded}
        activeHeadSha={activeHeadSha}
        canCreatePr={canCreatePr}
        onOpenCreatePr={() => {
          if (canCreatePr) setPrDialogOpen(true)
        }}
        onRefresh={handleManualGitHubRefresh}
      />

      {/* Section 3: Repository Hooks (prepare_scm_hook_plan -> SHA-256 Dialog -> execute_approved_scm_hook) */}
      {primaryWorktree && (
        <section className="flex flex-wrap items-center gap-1.5" data-slot="scm-hooks-section">
          <Button
            size="xs"
            variant="default"
            data-scm-hook-push-btn
            onClick={() =>
              void prepareScmHookPlan(primaryWorktree.worktree_id, { kind: 'push', remote: 'origin' }, true)
            }
          >
            <Icon name="shield" size={12} />
            {t('git.runPushCheck')}
          </Button>
          {!compact && (
            <Button
              size="xs"
              variant="ghost"
              data-scm-hook-setup-btn
              onClick={() =>
                void prepareScmHookPlan(
                  primaryWorktree.worktree_id,
                  { kind: 'worktree_setup', setup_label: primaryWorktree.display_label },
                  true,
                )
              }
            >
              <Icon name="terminal" size={12} />
              {t('git.runSetupCheck')}
            </Button>
          )}
        </section>
      )}

      {/* Controlled Create Pull Request Dialog (INV-ADE-02) */}
      <GitHubCreatePrDialog
        open={prDialogOpen}
        onOpenChange={setPrDialogOpen}
        scopeId={scopeId}
        resolvedRemote={resolvedRemote}
        activeWorktrees={activeWorktrees}
        onCreated={handleManualGitHubRefresh}
      />
    </div>
  )
}
