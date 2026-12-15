// D16/D18 Git Worktree, GitHub PR/CI Summary & Fail-Closed SCM Hook Approval Panel.
// Progressive disclosure iron law: ONLY rendered when `workspace.kind === 'git_repo'`;
// 100% hidden for `unbound` and plain `directory` workspaces.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type {
  CheckRunStatus,
  WorkspaceScope,
  WorktreeReclaimOutcome,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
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

function formatReclaimNotice(outcome: WorktreeReclaimOutcome, t: (k: string, opts?: Record<string, unknown>) => string): string | null {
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

function checkStatusMeta(
  status: CheckRunStatus,
  t: (k: string) => string,
): { dot: 'on' | 'info' | 'warn' | 'off'; label: string } {
  switch (status) {
    case 'completed':
      return { dot: 'on', label: t('git.githubCheckCompleted') }
    case 'in_progress':
      return { dot: 'info', label: t('git.githubCheckInProgress') }
    case 'queued':
      return { dot: 'warn', label: t('git.githubCheckQueued') }
    case 'cancelled':
      return { dot: 'off', label: t('git.githubCheckCancelled') }
    case 'superseded':
      return { dot: 'off', label: t('git.githubCheckSuperseded') }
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
                    <code
                      data-hook-file-sha256
                      className="break-all font-mono text-[11px] text-ink-2"
                    >
                      {hook.identity.sha256}
                    </code>
                  </div>
                ))}
              </div>
            </div>

            <DialogFooter>
              <Button
                size="sm"
                variant="ghost"
                data-hook-cancel-btn
                disabled={executing}
                onClick={clearPendingHookPlan}
              >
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
  const reclaimingWorktreeIds = useAppStore((s) => s.reclaimingWorktreeIds)
  const worktreeReclaimNotice = useAppStore((s) => s.worktreeReclaimNotice)
  const githubSummaryByScope = useAppStore((s) => s.githubSummaryByScope)
  const githubLoading = useAppStore((s) => s.githubLoading)
  const refreshWorktrees = useAppStore((s) => s.refreshWorktrees)
  const createManagedWorktree = useAppStore((s) => s.createManagedWorktree)
  const switchWorktreeBranch = useAppStore((s) => s.switchWorktreeBranch)
  const reclaimManagedWorktree = useAppStore((s) => s.reclaimManagedWorktree)
  const clearWorktreeReclaimNotice = useAppStore((s) => s.clearWorktreeReclaimNotice)
  const fetchGitHubSummary = useAppStore((s) => s.fetchGitHubSummary)
  const prepareScmHookPlan = useAppStore((s) => s.prepareScmHookPlan)

  const [newBranch, setNewBranch] = useState('')
  const [switchingId, setSwitchingId] = useState<string | null>(null)
  const [switchBranchDraft, setSwitchBranchDraft] = useState('')

  const gitWorkspace = workspace.kind === 'git_repo' ? workspace : null
  const scopeId = gitWorkspace?.scope_id ?? null
  const safeRepoName = gitWorkspace
    ? readableWorkspaceName(gitWorkspace, t('chat.workspaceBoundLabel'))
    : ''
  const repoSlug = gitWorkspace ? `hexagon-org/${safeRepoName}` : ''

  useEffect(() => {
    // W2-QA-FIX-UI (B2): clear stale local branch-switch/create drafts and any reclaim notice
    // belonging to a different workspace scope whenever `scopeId` changes, then refresh worktrees.
    setSwitchingId(null)
    setSwitchBranchDraft('')
    setNewBranch('')
    const notice = useAppStore.getState().worktreeReclaimNotice
    if (notice && notice.workspaceScopeId !== scopeId) {
      clearWorktreeReclaimNotice()
    }
    if (!scopeId) return
    void refreshWorktrees(scopeId)
    void fetchGitHubSummary(scopeId, repoSlug)
  }, [scopeId, repoSlug, refreshWorktrees, fetchGitHubSummary, clearWorktreeReclaimNotice])

  // Hard progressive-disclosure guard: 100% hidden when workspace is not a Git repo!
  if (!gitWorkspace || !scopeId) {
    return null
  }

  const worktrees: WorktreeSummary[] = worktreesByScope[scopeId] ?? []
  const githubSummary = githubSummaryByScope[scopeId] ?? null
  const scopedReclaimNotice =
    worktreeReclaimNotice && worktreeReclaimNotice.workspaceScopeId === scopeId
      ? worktreeReclaimNotice
      : null
  const reclaimText = scopedReclaimNotice
    ? formatReclaimNotice(scopedReclaimNotice.outcome, t)
    : null

  const primaryWorktree = worktrees[0] ?? null

  return (
    <div
      data-slot="git-worktree-github-panel"
      data-git-scope={scopeId}
      className={compact ? 'flex flex-col gap-3 border-t border-line-soft pt-2.5' : 'flex flex-col gap-4'}
    >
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

        <form
          className="flex items-center gap-1.5"
          onSubmit={(e) => {
            e.preventDefault()
            const branch = newBranch.trim()
            if (!branch) return
            void createManagedWorktree(scopeId, branch, gitWorkspace.branch ?? 'main')
            setNewBranch('')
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
            disabled={!newBranch.trim()}
            data-worktree-create-btn
          >
            <Icon name="plus" size={12} />
            {t('git.createWorktree')}
          </Button>
        </form>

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
            {worktrees.map((wt) => {
              const isPrimary = wt.kind === 'shared_checkout'
              const isSwitching = switchingId === wt.worktree_id
              return (
                <div
                  key={wt.worktree_id}
                  data-worktree-row={wt.worktree_id}
                  data-worktree-kind={wt.kind}
                  className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                >
                  <div className="flex flex-wrap items-center justify-between gap-1.5">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <Icon name="branch" size={12} className="shrink-0 text-ink-2" />
                      <span className="truncate font-mono text-[12px] font-medium text-ink">
                        {wt.branch_name}
                      </span>
                      <Badge variant="neutral">
                        <Dot tone={isPrimary ? 'off' : 'info'} />
                        {isPrimary ? t('git.worktreePrimary') : t('git.worktreeManaged')}
                      </Badge>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <Button
                        size="xs"
                        variant="ghost"
                        data-worktree-switch-trigger={wt.worktree_id}
                        onClick={() => {
                          setSwitchingId(isSwitching ? null : wt.worktree_id)
                          setSwitchBranchDraft(wt.branch_name)
                        }}
                      >
                        {t('git.switchBranch')}
                      </Button>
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
                    </div>
                  </div>

                  {isSwitching && (
                    <form
                      className="flex items-center gap-1.5 pt-1"
                      onSubmit={(e) => {
                        e.preventDefault()
                        if (!switchBranchDraft.trim()) return
                        void switchWorktreeBranch(wt.worktree_id, scopeId, switchBranchDraft.trim())
                        setSwitchingId(null)
                      }}
                    >
                      <Input
                        data-worktree-switch-input={wt.worktree_id}
                        value={switchBranchDraft}
                        onChange={(e) => setSwitchBranchDraft(e.target.value)}
                        placeholder={t('git.switchBranchPlaceholder')}
                        aria-label={t('git.switchBranchPlaceholder')}
                        className="h-7 flex-1 font-mono text-[11.5px]"
                      />
                      <Button size="xs" variant="primary" type="submit" data-worktree-switch-submit={wt.worktree_id}>
                        {t('common.confirm')}
                      </Button>
                    </form>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </section>

      {/* Section 2: GitHub PRs & CI Checks (with ETag 304 & remaining API budget) */}
      <section className="flex flex-col gap-2" data-slot="github-summary-section">
        <div className="flex flex-wrap items-center justify-between gap-1.5">
          <div className="flex items-center gap-1.5 text-[12px] font-medium text-ink">
            <Icon name="diff" size={13} className="text-ink-2" />
            <span>{t('git.sectionGitHub')}</span>
          </div>
          <Button
            size="xs"
            variant="ghost"
            loading={githubLoading}
            data-github-refresh-btn
            onClick={() => void fetchGitHubSummary(scopeId, repoSlug)}
          >
            <Icon name="refresh" size={11} />
            {t('git.githubRefresh')}
          </Button>
        </div>

        {githubSummary ? (
          <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] shadow-[inset_0_0_0_1px_var(--line-soft)]">
            <div className="flex flex-wrap items-center gap-1.5">
              {(githubSummary.not_modified_304 || githubSummary.etag_cache_hit) && (
                <Badge variant="neutral" data-github-etag-304>
                  {t('git.githubCache304')}
                </Badge>
              )}
              {githubSummary.quota && (
                <Badge variant="line" data-github-quota-budget>
                  {t('git.githubQuotaRemaining', {
                    remaining: githubSummary.quota.remaining,
                    limit: githubSummary.quota.limit,
                    pct: Math.round(
                      githubSummary.quota.remaining_percent ??
                        (githubSummary.quota.limit > 0
                          ? (githubSummary.quota.remaining / githubSummary.quota.limit) * 100
                          : 0),
                    ),
                  })}
                </Badge>
              )}
            </div>

            {githubSummary.pull_requests.slice(0, compact ? 2 : 5).map((pr) => (
              <div
                key={pr.number}
                data-github-pr={pr.number}
                className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-surface px-2 py-1.5"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate font-medium text-ink">
                    #{pr.number} {pr.title}
                  </div>
                  {pr.head_ref && (
                    <div className="truncate font-mono text-[10.5px] text-ink-3">
                      {pr.head_ref} → {pr.base_ref ?? 'main'}
                    </div>
                  )}
                </div>
                <Badge variant="neutral">
                  <Dot tone={pr.draft ? 'off' : 'on'} />
                  {pr.draft ? t('git.githubPrDraft') : t('git.githubPrOpen')}
                </Badge>
              </div>
            ))}

            {githubSummary.check_runs.length > 0 && (
              <div className="flex flex-wrap gap-1.5 pt-0.5" data-github-checks>
                {githubSummary.check_runs.map((chk) => {
                  const meta = checkStatusMeta(chk.status, t)
                  return (
                    <Badge key={chk.run_id} variant="neutral" data-github-check={chk.check_name}>
                      <Dot tone={meta.dot} />
                      {chk.check_name} · {meta.label}
                    </Badge>
                  )
                })}
              </div>
            )}
          </div>
        ) : (
          <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
            {t('git.githubEmpty')}
          </div>
        )}
      </section>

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
    </div>
  )
}
