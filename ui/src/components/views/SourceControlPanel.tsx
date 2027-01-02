// V38-UI-GIT-SEARCH Working-Tree Source Control Panel (P1-1, R2 B6/N2, D37 neutral, 0 new OKLCH tokens).
// - Branch/upstream/ahead-behind/repo_state header + Fetch / Pull / Push (native approval)
// - Commit box (⌘↵ commit, Amend, optional AI-Native DraftGitCommitIntent, PushHookGate approval)
// - Optional collapsible Advanced options (skip_hooks, pull --rebase, push --force-with-lease)
// - Conflicted (unmerged) / Staged Changes / Changes / Untracked groups + Stage / Unstage / Working Diff / Discard
// - Inline two-step keyboard-accessible confirmation for destructive Discard & Stash Drop (Esc cancels)
// - Single-hunk Stage Hunk / Unstage Hunk (ApplyGitHunkIndex CAS) reusing DiffHunkBlock cleanly
// - Unified busyOp + slice gitOpBusy concurrency lock across all write actions
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Archive,
  ArrowDown,
  ArrowDownToLine,
  ArrowUp,
  ArrowUpFromLine,
  ChevronDown,
  ChevronRight,
  CloudDownload,
  FileDiff,
  GitBranch,
  GitCommitHorizontal,
  Minus,
  Plus,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  X,
} from 'lucide-react'
import type { DiffHunk, GitFileStatusKind, GitStatusEntry, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { DiffHunkBlock } from '@/components/views/DiffHunkBlock'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'

function statusLetter(kind: GitFileStatusKind | null | undefined, untracked?: boolean): string {
  if (untracked || kind === 'untracked') return '?'
  if (kind === 'added') return 'A'
  if (kind === 'deleted') return 'D'
  if (kind === 'renamed') return 'R'
  if (kind === 'copied') return 'C'
  if (kind === 'unmerged') return 'U'
  if (kind === 'type_changed') return 'T'
  return 'M'
}

const EMPTY_STATUS_ENTRIES: GitStatusEntry[] = []

function serializeDiffHunkPatch(relPath: string, hunk: DiffHunk): string {
  const bodyLines = hunk.lines.map((ln) => {
    const prefix = ln.kind === 'added' ? '+' : ln.kind === 'removed' ? '-' : ' '
    return `${prefix}${ln.text}`
  })
  return [`--- a/${relPath}`, `+++ b/${relPath}`, hunk.header, ...bodyLines, ''].join('\n')
}

type PendingDestructiveAction =
  | { kind: 'discard'; relPath: string; includeUntracked: boolean }
  | { kind: 'stash_drop'; index: number; stashRef: string }

export function SourceControlPanel({
  workspace,
  compact = false,
}: {
  workspace: Extract<WorkspaceScope, { kind: 'git_repo' }>
  compact?: boolean
}) {
  const { t } = useTranslation()
  const scopeId = workspace.scope_id

  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const refreshGitWorkingStatus = useAppStore((s) => s.refreshGitWorkingStatus)
  const loadGitWorkingDiff = useAppStore((s) => s.loadGitWorkingDiff)
  const listGitStashes = useAppStore((s) => s.listGitStashes)
  const loadGitCommitLog = useAppStore((s) => s.loadGitCommitLog)
  const stageGitPaths = useAppStore((s) => s.stageGitPaths)
  const unstageGitPaths = useAppStore((s) => s.unstageGitPaths)
  const applyGitHunkIndex = useAppStore((s) => s.applyGitHunkIndex)
  const discardGitWorkingPaths = useAppStore((s) => s.discardGitWorkingPaths)
  const createGitCommit = useAppStore((s) => s.createGitCommit)
  const runGitStashOp = useAppStore((s) => s.runGitStashOp)
  const runGitSyncOp = useAppStore((s) => s.runGitSyncOp)
  const draftGitCommitIntent = useAppStore((s) => s.draftGitCommitIntent)
  const setGitCommitDraftMessage = useAppStore((s) => s.setGitCommitDraftMessage)
  const setGitCommitAmend = useAppStore((s) => s.setGitCommitAmend)
  const clearGitOpError = useAppStore((s) => s.clearGitOpError)

  const bucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const status = bucket.gitStatus

  const [selectedDiff, setSelectedDiff] = useState<{ relPath: string; staged: boolean } | null>(null)
  const [stashesOpen, setStashesOpen] = useState(false)
  const [commitsOpen, setCommitsOpen] = useState(false)
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const [skipHooks, setSkipHooks] = useState(false)
  const [pullRebase, setPullRebase] = useState(false)
  const [pushForceWithLease, setPushForceWithLease] = useState(false)
  const [stashMessage, setStashMessage] = useState('')
  const [stashIncludeUntracked, setStashIncludeUntracked] = useState(true)
  const [pendingConfirm, setPendingConfirm] = useState<PendingDestructiveAction | null>(null)
  const [busyOp, setBusyOp] = useState<string | null>(null)
  const [syncedScopeId, setSyncedScopeId] = useState(scopeId)

  if (scopeId !== syncedScopeId) {
    setSyncedScopeId(scopeId)
    setSelectedDiff(null)
    setStashMessage('')
    setPendingConfirm(null)
  }

  useEffect(() => {
    void Promise.all([
      refreshGitWorkingStatus(scopeId),
      listGitStashes(scopeId),
      loadGitCommitLog(scopeId, { limit: 15 }),
    ])
  }, [scopeId, refreshGitWorkingStatus, listGitStashes, loadGitCommitLog])

  const entries = status?.entries ?? EMPTY_STATUS_ENTRIES
  const isUnmerged = (e: GitStatusEntry): boolean => e.staged === 'unmerged' || e.unstaged === 'unmerged'
  const conflictedEntries = entries.filter(isUnmerged)
  const stagedEntries = entries.filter((e) => !isUnmerged(e) && e.staged != null)
  const unstagedEntries = entries.filter((e) => !isUnmerged(e) && e.unstaged != null && !e.untracked)
  const untrackedEntries = entries.filter((e) => !isUnmerged(e) && e.untracked)

  const isBusy = bucket.gitOpBusy || Boolean(busyOp)
  const selectedDiffKey = selectedDiff ? `${selectedDiff.relPath}:${selectedDiff.staged ? 'staged' : 'wt'}` : ''
  const selectedDiffEntry = selectedDiffKey ? (bucket.workingDiffByKey[selectedDiffKey] ?? null) : null

  const openWorkingDiff = (relPath: string, staged: boolean) => {
    setSelectedDiff({ relPath, staged })
    void loadGitWorkingDiff(scopeId, relPath, staged)
  }

  const runWrite = async (tag: string, fn: () => Promise<unknown>) => {
    if (isBusy) return
    setBusyOp(tag)
    try {
      await fn()
    } finally {
      setBusyOp(null)
    }
  }

  const isUnbornRepo = status?.head_oid == null
  const effectiveAmend = !isUnbornRepo && bucket.commitAmend

  const handleCommit = async () => {
    if (!bucket.commitDraftMessage.trim() || isBusy) return
    await runWrite('commit', () => createGitCommit(scopeId, bucket.commitDraftMessage, effectiveAmend, skipHooks))
  }

  const handleSync = async (kind: 'fetch' | 'pull' | 'push') => {
    await runWrite(`sync:${kind}`, async () => {
      if (kind === 'fetch') await runGitSyncOp(scopeId, { kind: 'fetch' })
      else if (kind === 'pull') await runGitSyncOp(scopeId, { kind: 'pull', rebase: pullRebase })
      else {
        await runGitSyncOp(scopeId, {
          kind: 'push',
          force_with_lease: pushForceWithLease,
          set_upstream: !status?.upstream,
        })
      }
    })
  }

  const handleConfirmDestructive = async () => {
    const action = pendingConfirm
    if (!action || isBusy) return
    setPendingConfirm(null)
    if (action.kind === 'discard') {
      await runWrite(`discard:${action.relPath}`, () =>
        discardGitWorkingPaths(scopeId, [action.relPath], action.includeUntracked),
      )
    } else {
      await runWrite(`stash:drop:${action.index}`, () =>
        runGitStashOp(scopeId, {
          kind: 'drop',
          index: action.index,
          host_approval_receipt_id: null,
        }),
      )
    }
  }

  const handleRefreshAll = () => {
    void Promise.all([
      refreshGitWorkingStatus(scopeId),
      listGitStashes(scopeId),
      loadGitCommitLog(scopeId, { limit: 15 }),
    ])
  }

  const repoState = status?.repo_state ?? 'clean'
  const branchLabel = status?.branch ?? workspace.branch ?? status?.head_oid?.slice(0, 7) ?? 'HEAD'
  const scOpError = bucket.gitOpError && bucket.gitOpError.surface !== 'worktree' ? bucket.gitOpError : null
  const inlineError = scOpError?.message ?? bucket.gitStatusError ?? null
  const canCommit =
    bucket.commitDraftMessage.trim().length > 0 && (stagedEntries.length > 0 || effectiveAmend) && !isBusy

  return (
    <section
      data-slot="source-control-panel"
      data-sc-scope={scopeId}
      className="flex flex-col gap-3 border-b border-line-soft pb-3"
    >
      {/* Header: Branch, Upstream Ahead/Behind, Repo State, Sync & Refresh */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <GitBranch className="size-3.5 shrink-0 text-ink-2" />
          <span data-sc-branch className="truncate font-mono text-[12px] font-medium text-ink">
            {branchLabel}
          </span>
          {status?.upstream && (
            <span
              data-sc-ahead-behind
              className="inline-flex shrink-0 items-center gap-1 rounded-[var(--r-xs)] bg-inset px-1.5 py-0.5 font-mono text-[10.5px] text-ink-3 tabular-nums ring-1 ring-line-soft"
            >
              <span className="inline-flex items-center gap-0.5">
                <ArrowUp className="size-2.5" />
                {status.ahead ?? 0}
              </span>
              <span className="inline-flex items-center gap-0.5">
                <ArrowDown className="size-2.5" />
                {status.behind ?? 0}
              </span>
            </span>
          )}
          {repoState !== 'clean' && (
            <Badge variant="neutral" data-sc-repo-state={repoState} className="h-[18px] px-1.5 text-[10px]">
              {repoState}
            </Badge>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <ExpandableIconButton
            size="xs"
            variant="ghost"
            data-sc-sync-fetch
            label={t('git.scFetch')}
            icon={<CloudDownload className="size-[13px]" />}
            disabled={isBusy}
            loading={busyOp === 'sync:fetch'}
            onClick={() => void handleSync('fetch')}
          />
          <ExpandableIconButton
            size="xs"
            variant="ghost"
            data-sc-sync-pull
            label={t('git.scPull')}
            icon={<ArrowDownToLine className="size-[13px]" />}
            disabled={isBusy}
            loading={busyOp === 'sync:pull'}
            onClick={() => void handleSync('pull')}
          />
          <ExpandableIconButton
            size="xs"
            variant="default"
            data-sc-sync-push
            label={t('git.scPush')}
            icon={<ArrowUpFromLine className="size-[13px]" />}
            disabled={isBusy}
            loading={busyOp === 'sync:push'}
            onClick={() => void handleSync('push')}
          />
          <IconButton
            size="sm"
            data-sc-refresh
            label={t('git.scRefresh')}
            disabled={bucket.gitStatusLoading}
            onClick={handleRefreshAll}
            className="size-6"
          >
            <RefreshCw className={bucket.gitStatusLoading ? 'hx-spin size-3' : 'size-3'} />
          </IconButton>
        </div>
      </div>

      {/* V415 §5 + §7: Persistent dismissible inline error banner for Git write & status failures */}
      {inlineError && (
        <div
          role="alert"
          data-sc-error-banner=""
          data-sc-error-code={scOpError?.code ?? undefined}
          className="flex items-start justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-2 text-[11.5px] text-ink ring-1 ring-line"
        >
          <div className="flex min-w-0 flex-1 items-start gap-1.5">
            <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-red-ink" aria-hidden="true" />
            <span className="min-w-0 break-words leading-snug">{inlineError}</span>
          </div>
          <IconButton
            size="sm"
            data-sc-error-dismiss=""
            label={t('common.dismiss')}
            onClick={() => clearGitOpError(scopeId)}
            className="size-5 shrink-0"
          >
            <X className="size-3" />
          </IconButton>
        </div>
      )}

      {/* B6: Inline Two-Step Destructive Confirmation (Discard / Stash Drop, Esc cancels) */}
      {pendingConfirm && (
        <div
          role="alertdialog"
          aria-label={t('git.scConfirmDestructiveTitle')}
          data-sc-confirm-destructive={pendingConfirm.kind}
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              setPendingConfirm(null)
            }
          }}
          className="flex flex-col gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset p-2.5 text-[11.5px] ring-1 ring-line"
        >
          <p className="font-medium text-ink">
            {pendingConfirm.kind === 'discard'
              ? t('git.scConfirmDiscardPrompt', { path: pendingConfirm.relPath })
              : t('git.scConfirmStashDropPrompt', { stashRef: pendingConfirm.stashRef })}
          </p>
          <div className="flex items-center justify-end gap-1.5">
            <Button
              size="xs"
              variant="ghost"
              data-sc-confirm-cancel
              autoFocus
              disabled={isBusy}
              onClick={() => setPendingConfirm(null)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="danger"
              data-sc-confirm-proceed
              disabled={isBusy}
              onClick={() => void handleConfirmDestructive()}
            >
              {pendingConfirm.kind === 'discard' ? t('git.scDiscardFile') : t('git.scStashDrop')}
            </Button>
          </div>
        </div>
      )}

      {/* Commit Box */}
      <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 ring-1 ring-line-soft">
        <textarea
          data-sc-commit-input
          rows={compact ? 2 : 3}
          value={bucket.commitDraftMessage}
          disabled={isBusy}
          aria-label={t('git.scCommitPlaceholder')}
          placeholder={t('git.scCommitPlaceholder')}
          onChange={(e) => setGitCommitDraftMessage(scopeId, e.target.value)}
          onKeyDown={(e) => {
            if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && canCommit) {
              e.preventDefault()
              void handleCommit()
            }
          }}
          className="hx-focus w-full resize-none rounded-[var(--r-xs)] bg-surface px-2 py-1.5 text-[12px] text-ink ring-1 ring-line placeholder:text-ink-3 disabled:opacity-60"
        />

        <div className="flex flex-wrap items-center justify-between gap-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <label
              title={isUnbornRepo ? t('git.scAmendUnbornDisabled') : undefined}
              className={[
                'inline-flex items-center gap-1 text-[11px] text-ink-2 select-none',
                isUnbornRepo ? 'cursor-not-allowed opacity-55' : 'cursor-pointer',
              ].join(' ')}
            >
              <input
                type="checkbox"
                data-sc-amend-checkbox
                disabled={isBusy || isUnbornRepo}
                checked={effectiveAmend}
                onChange={(e) => setGitCommitAmend(scopeId, e.target.checked)}
                className="accent-[var(--accent-strong)]"
              />
              <span>{t('git.scAmend')}</span>
            </label>
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              data-sc-ai-draft-btn
              label={t('git.scAiDraftCommit')}
              icon={<Sparkles className="size-[13px]" />}
              loading={bucket.draftingCommitIntent}
              disabled={bucket.draftingCommitIntent || isBusy || entries.length === 0}
              onClick={() => void draftGitCommitIntent(scopeId)}
            />
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              data-sc-advanced-toggle
              aria-expanded={advancedOpen}
              label={t('git.scAdvancedOptions')}
              icon={<SlidersHorizontal className="size-[13px]" />}
              onClick={() => setAdvancedOpen((v) => !v)}
              className={advancedOpen ? 'bg-hover-2 text-ink' : undefined}
            />
          </div>

          <Button
            size="xs"
            variant="primary"
            data-sc-commit-btn
            disabled={!canCommit}
            loading={busyOp === 'commit'}
            onClick={() => void handleCommit()}
          >
            <GitCommitHorizontal className="size-3" />
            {t('git.scCommit')}
          </Button>
        </div>

        {/* N2: Optional Collapsible Advanced Git Options */}
        {advancedOpen && (
          <div
            data-slot="sc-advanced-options"
            className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line-soft pt-1.5 text-[11px] text-ink-2"
          >
            <label className="inline-flex cursor-pointer items-center gap-1 select-none">
              <input
                type="checkbox"
                data-sc-skip-hooks-checkbox
                disabled={isBusy}
                checked={skipHooks}
                onChange={(e) => setSkipHooks(e.target.checked)}
                className="accent-[var(--accent-strong)]"
              />
              <span>{t('git.scSkipHooks')}</span>
            </label>
            <label className="inline-flex cursor-pointer items-center gap-1 select-none">
              <input
                type="checkbox"
                data-sc-pull-rebase-checkbox
                disabled={isBusy}
                checked={pullRebase}
                onChange={(e) => setPullRebase(e.target.checked)}
                className="accent-[var(--accent-strong)]"
              />
              <span>{t('git.scPullRebase')}</span>
            </label>
            <label className="inline-flex cursor-pointer items-center gap-1 select-none">
              <input
                type="checkbox"
                data-sc-push-lease-checkbox
                disabled={isBusy}
                checked={pushForceWithLease}
                onChange={(e) => setPushForceWithLease(e.target.checked)}
                className="accent-[var(--accent-strong)]"
              />
              <span>{t('git.scPushForceWithLease')}</span>
            </label>
          </div>
        )}

        {bucket.commitDraftSuggestion && (bucket.commitDraftSuggestion.clusters?.length ?? 0) > 0 && (
          <div data-sc-ai-clusters className="mt-1 flex flex-wrap gap-1 border-t border-line-soft pt-1.5">
            {bucket.commitDraftSuggestion.clusters?.map((cl, idx) => (
              <Badge key={`${cl.label}-${idx}`} variant="neutral" className="text-[10px]">
                {cl.label} ({cl.rel_paths?.length ?? 0})
              </Badge>
            ))}
          </div>
        )}
      </div>

      {status?.truncated && (
        <div
          data-sc-truncated-banner
          className="rounded-[var(--r-xs)] bg-inset px-2 py-1 text-[11px] text-ink-3 ring-1 ring-line-soft"
        >
          {t('git.scStatusTruncated')}
        </div>
      )}

      {/* B6: Conflicted (Unmerged) Files */}
      {conflictedEntries.length > 0 && (
        <div data-sc-group="conflicted" className="flex flex-col gap-1">
          <div className="flex items-center justify-between px-0.5 text-[11px] font-medium text-red-ink">
            <span className="inline-flex items-center gap-1">
              <AlertTriangle className="size-3" />
              {t('git.scConflicted')} ({conflictedEntries.length})
            </span>
          </div>
          {conflictedEntries.map((entry) => (
            <div
              key={`conflicted:${entry.rel_path}`}
              data-sc-file-row={`conflicted:${entry.rel_path}`}
              className="flex items-center gap-1.5 rounded-[6px] border-l-2 border-l-[var(--red)] bg-inset px-2 py-1 text-[11.5px]"
            >
              <span className="w-4 shrink-0 font-mono text-[10.5px] font-semibold text-red-ink">U</span>
              <button
                type="button"
                data-sc-open-diff={`conflicted:${entry.rel_path}`}
                onClick={() => openWorkingDiff(entry.rel_path, false)}
                className="hx-focus min-w-0 flex-1 cursor-pointer truncate text-left font-mono text-ink hover:underline"
              >
                {entry.rel_path}
              </button>
              <IconButton
                size="sm"
                data-sc-diff-btn={`conflicted:${entry.rel_path}`}
                label={t('git.scViewDiff')}
                onClick={() => openWorkingDiff(entry.rel_path, false)}
                className="size-5"
              >
                <FileDiff className="size-3" />
              </IconButton>
              <IconButton
                size="sm"
                data-sc-stage-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scStageFile')}
                onClick={() => void runWrite(`stage:${entry.rel_path}`, () => stageGitPaths(scopeId, [entry.rel_path]))}
                className="size-5"
              >
                <Plus className="size-3" />
              </IconButton>
            </div>
          ))}
        </div>
      )}

      {/* Staged Changes */}
      <div data-sc-group="staged" className="flex flex-col gap-1">
        <div className="flex items-center justify-between px-0.5 text-[11px] font-medium text-ink-2">
          <span>
            {t('git.scStagedChanges')} ({stagedEntries.length})
          </span>
          {stagedEntries.length > 0 && (
            <Button
              size="xs"
              variant="ghost"
              data-sc-unstage-all
              disabled={isBusy}
              onClick={() =>
                void runWrite('unstage_all', () =>
                  unstageGitPaths(
                    scopeId,
                    stagedEntries.map((e) => e.rel_path),
                  ),
                )
              }
            >
              <Minus className="size-3" />
              {t('git.scUnstageAll')}
            </Button>
          )}
        </div>
        {stagedEntries.length === 0 ? (
          <p className="px-1 text-[11px] text-ink-3">{t('git.scEmptyGroup')}</p>
        ) : (
          stagedEntries.map((entry) => (
            <div
              key={`staged:${entry.rel_path}`}
              data-sc-file-row={`staged:${entry.rel_path}`}
              className="flex items-center gap-1.5 rounded-[6px] bg-inset px-2 py-1 text-[11.5px]"
            >
              <span className="w-4 shrink-0 font-mono text-[10.5px] font-semibold text-green-ink">
                {statusLetter(entry.staged)}
              </span>
              <button
                type="button"
                data-sc-open-diff={`staged:${entry.rel_path}`}
                onClick={() => openWorkingDiff(entry.rel_path, true)}
                className="hx-focus min-w-0 flex-1 cursor-pointer truncate text-left font-mono text-ink hover:underline"
              >
                {entry.rel_path}
              </button>
              <IconButton
                size="sm"
                data-sc-diff-btn={`staged:${entry.rel_path}`}
                label={t('git.scViewDiff')}
                onClick={() => openWorkingDiff(entry.rel_path, true)}
                className="size-5"
              >
                <FileDiff className="size-3" />
              </IconButton>
              <IconButton
                size="sm"
                data-sc-unstage-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scUnstageFile')}
                onClick={() => void runWrite(`unstage:${entry.rel_path}`, () => unstageGitPaths(scopeId, [entry.rel_path]))}
                className="size-5"
              >
                <Minus className="size-3" />
              </IconButton>
            </div>
          ))
        )}
      </div>

      {/* Unstaged Changes */}
      <div data-sc-group="changes" className="flex flex-col gap-1">
        <div className="flex items-center justify-between px-0.5 text-[11px] font-medium text-ink-2">
          <span>
            {t('git.scChanges')} ({unstagedEntries.length})
          </span>
          {unstagedEntries.length > 0 && (
            <Button
              size="xs"
              variant="ghost"
              data-sc-stage-all
              disabled={isBusy}
              onClick={() =>
                void runWrite('stage_all', () =>
                  stageGitPaths(
                    scopeId,
                    unstagedEntries.map((e) => e.rel_path),
                  ),
                )
              }
            >
              <Plus className="size-3" />
              {t('git.scStageAll')}
            </Button>
          )}
        </div>
        {unstagedEntries.length === 0 ? (
          <p className="px-1 text-[11px] text-ink-3">{t('git.scEmptyGroup')}</p>
        ) : (
          unstagedEntries.map((entry) => (
            <div
              key={`wt:${entry.rel_path}`}
              data-sc-file-row={`wt:${entry.rel_path}`}
              className="flex items-center gap-1.5 rounded-[6px] bg-inset px-2 py-1 text-[11.5px]"
            >
              <span className="w-4 shrink-0 font-mono text-[10.5px] font-semibold text-ink-2">
                {statusLetter(entry.unstaged)}
              </span>
              <button
                type="button"
                data-sc-open-diff={`wt:${entry.rel_path}`}
                onClick={() => openWorkingDiff(entry.rel_path, false)}
                className="hx-focus min-w-0 flex-1 cursor-pointer truncate text-left font-mono text-ink hover:underline"
              >
                {entry.rel_path}
              </button>
              <IconButton
                size="sm"
                data-sc-diff-btn={`wt:${entry.rel_path}`}
                label={t('git.scViewDiff')}
                onClick={() => openWorkingDiff(entry.rel_path, false)}
                className="size-5"
              >
                <FileDiff className="size-3" />
              </IconButton>
              <IconButton
                size="sm"
                data-sc-stage-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scStageFile')}
                onClick={() => void runWrite(`stage:${entry.rel_path}`, () => stageGitPaths(scopeId, [entry.rel_path]))}
                className="size-5"
              >
                <Plus className="size-3" />
              </IconButton>
              <IconButton
                size="sm"
                data-sc-discard-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scDiscardFile')}
                onClick={() =>
                  setPendingConfirm({ kind: 'discard', relPath: entry.rel_path, includeUntracked: false })
                }
                className="size-5 text-red-ink"
              >
                <RotateCcw className="size-3" />
              </IconButton>
            </div>
          ))
        )}
      </div>

      {/* Untracked Files */}
      {untrackedEntries.length > 0 && (
        <div data-sc-group="untracked" className="flex flex-col gap-1">
          <div className="flex items-center justify-between px-0.5 text-[11px] font-medium text-ink-2">
            <span>
              {t('git.scUntracked')} ({untrackedEntries.length})
            </span>
          </div>
          {untrackedEntries.map((entry) => (
            <div
              key={`untracked:${entry.rel_path}`}
              data-sc-file-row={`untracked:${entry.rel_path}`}
              className="flex items-center gap-1.5 rounded-[6px] bg-inset px-2 py-1 text-[11.5px]"
            >
              <span className="w-4 shrink-0 font-mono text-[10.5px] font-semibold text-ink-3">?</span>
              <span className="min-w-0 flex-1 truncate font-mono text-ink-2">{entry.rel_path}</span>
              <IconButton
                size="sm"
                data-sc-stage-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scStageFile')}
                onClick={() => void runWrite(`stage:${entry.rel_path}`, () => stageGitPaths(scopeId, [entry.rel_path]))}
                className="size-5"
              >
                <Plus className="size-3" />
              </IconButton>
              <IconButton
                size="sm"
                data-sc-discard-file={entry.rel_path}
                disabled={isBusy}
                label={t('git.scDiscardFile')}
                onClick={() =>
                  setPendingConfirm({ kind: 'discard', relPath: entry.rel_path, includeUntracked: true })
                }
                className="size-5 text-red-ink"
              >
                <Trash2 className="size-3" />
              </IconButton>
            </div>
          ))}
        </div>
      )}

      {/* Working Diff Viewer with Single-Hunk Stage / Unstage CAS (reusing DiffHunkBlock) */}
      {selectedDiff && (
        <div
          data-slot="sc-working-diff"
          className="flex flex-col overflow-hidden rounded-[var(--r-sm)] bg-surface ring-1 ring-line"
        >
          <div className="flex items-center justify-between gap-2 border-b border-line-soft bg-inset px-2.5 py-1.5 text-[11px]">
            <span className="min-w-0 truncate font-mono font-medium text-ink">
              {selectedDiff.relPath} · {selectedDiff.staged ? t('git.scStagedBadge') : t('git.scWorkingBadge')}
            </span>
            <Button size="xs" variant="ghost" onClick={() => setSelectedDiff(null)}>
              {t('common.close')}
            </Button>
          </div>
          {!selectedDiffEntry || selectedDiffEntry.hunks.length === 0 ? (
            <p className="px-3 py-3 text-center text-[11.5px] text-ink-3">{t('ide.diffNoChanges')}</p>
          ) : (
            <div className="max-h-[260px] overflow-auto font-mono text-[11px]">
              {selectedDiffEntry.hunks.map((hunk, hunkIdx) => {
                const expectedSha = selectedDiffEntry.current_sha256
                const isReverse = selectedDiff.staged
                return (
                  <DiffHunkBlock
                    key={`${selectedDiff.relPath}:${hunk.hunk_id}:${hunkIdx}`}
                    relPath={selectedDiff.relPath}
                    hunk={hunk}
                    hunkIndex={hunkIdx}
                    turnId={null}
                    checkpointAvailable={false}
                    currentSha256={expectedSha ?? null}
                    isLiveTurnRunning={false}
                    revertingHunkKey={null}
                    pendingAnnotations={[]}
                    totalPendingCount={0}
                    allowLineComments={false}
                    onRevertHunk={() => {}}
                    onAddAnnotation={() => ({ ok: true })}
                    hunkAction={{
                      label: isReverse ? t('git.scUnstageHunk') : t('git.scStageHunk'),
                      testId: `${isReverse ? 'unstage' : 'stage'}:${selectedDiff.relPath}:${hunkIdx}`,
                      disabled: !expectedSha || isBusy,
                      loading: busyOp === `hunk:${hunkIdx}`,
                      onClick: () => {
                        if (!expectedSha || isBusy) return
                        void runWrite(`hunk:${hunkIdx}`, () =>
                          applyGitHunkIndex(
                            scopeId,
                            selectedDiff.relPath,
                            serializeDiffHunkPatch(selectedDiff.relPath, hunk),
                            isReverse,
                            expectedSha,
                          ),
                        )
                      },
                    }}
                  />
                )
              })}
            </div>
          )}
        </div>
      )}

      {/* Collapsible Stashes */}
      <div data-slot="sc-stashes-section" className="flex flex-col gap-1.5 border-t border-line-soft pt-2">
        <button
          type="button"
          data-sc-stashes-toggle
          aria-expanded={stashesOpen}
          onClick={() => setStashesOpen((v) => !v)}
          className="hx-focus flex cursor-pointer items-center gap-1.5 text-left text-[11.5px] font-medium text-ink-2 hover:text-ink"
        >
          {stashesOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
          <Archive className="size-3" />
          <span>
            {t('git.scStashes')} ({bucket.stashes.length})
          </span>
        </button>

        {stashesOpen && (
          <div className="flex flex-col gap-1.5 pl-1">
            <form
              className="flex flex-wrap items-center gap-1.5"
              onSubmit={(e) => {
                e.preventDefault()
                void runWrite('stash:push', async () => {
                  const ok = await runGitStashOp(scopeId, {
                    kind: 'push',
                    message: stashMessage.trim() || null,
                    include_untracked: stashIncludeUntracked,
                  })
                  if (ok) setStashMessage('')
                })
              }}
            >
              <Input
                data-sc-stash-input
                value={stashMessage}
                disabled={isBusy}
                onChange={(e) => setStashMessage(e.target.value)}
                placeholder={t('git.scStashPlaceholder')}
                className="h-6 min-w-[120px] flex-1 text-[11px]"
              />
              <label className="inline-flex cursor-pointer items-center gap-1 text-[10.5px] text-ink-3 select-none">
                <input
                  type="checkbox"
                  disabled={isBusy}
                  checked={stashIncludeUntracked}
                  onChange={(e) => setStashIncludeUntracked(e.target.checked)}
                  className="accent-[var(--accent-strong)]"
                />
                <span>{t('git.scIncludeUntracked')}</span>
              </label>
              <Button size="xs" variant="default" type="submit" disabled={isBusy} data-sc-stash-push>
                {t('git.scStashPush')}
              </Button>
            </form>

            {bucket.stashes.length === 0 ? (
              <p className="text-[11px] text-ink-3">{t('git.scStashesEmpty')}</p>
            ) : (
              bucket.stashes.map((st) => (
                <div
                  key={st.stash_ref}
                  data-sc-stash-row={st.index}
                  className="flex items-center justify-between gap-1.5 rounded-[6px] bg-inset px-2 py-1 text-[11px]"
                >
                  <div className="min-w-0 flex-1">
                    <span className="font-mono text-[10.5px] text-ink-3">{st.stash_ref}</span>{' '}
                    <span className="truncate text-ink">{st.message}</span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={isBusy}
                      data-sc-stash-pop={st.index}
                      onClick={() => void runWrite(`stash:pop:${st.index}`, () => runGitStashOp(scopeId, { kind: 'pop', index: st.index }))}
                    >
                      {t('git.scStashPop')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      disabled={isBusy}
                      data-sc-stash-apply={st.index}
                      onClick={() =>
                        void runWrite(`stash:apply:${st.index}`, () => runGitStashOp(scopeId, { kind: 'apply', index: st.index }))
                      }
                    >
                      {t('git.scStashApply')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="text-red-ink"
                      disabled={isBusy}
                      data-sc-stash-drop={st.index}
                      onClick={() =>
                        setPendingConfirm({ kind: 'stash_drop', index: st.index, stashRef: st.stash_ref })
                      }
                    >
                      {t('git.scStashDrop')}
                    </Button>
                  </div>
                </div>
              ))
            )}
          </div>
        )}
      </div>

      {/* Collapsible Recent Commits */}
      <div data-slot="sc-commits-section" className="flex flex-col gap-1.5 border-t border-line-soft pt-2">
        <button
          type="button"
          data-sc-commits-toggle
          aria-expanded={commitsOpen}
          onClick={() => setCommitsOpen((v) => !v)}
          className="hx-focus flex cursor-pointer items-center gap-1.5 text-left text-[11.5px] font-medium text-ink-2 hover:text-ink"
        >
          {commitsOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
          <GitCommitHorizontal className="size-3" />
          <span>
            {t('git.scRecentCommits')} ({bucket.commits.length})
          </span>
        </button>

        {commitsOpen && (
          <div className="flex flex-col gap-1 pl-1">
            {bucket.commits.length === 0 ? (
              <p className="text-[11px] text-ink-3">{t('git.scCommitsEmpty')}</p>
            ) : (
              bucket.commits.map((c) => (
                <div
                  key={c.oid}
                  data-sc-commit-row={c.short_oid}
                  className="flex items-baseline gap-2 rounded-[6px] bg-inset px-2 py-1 text-[11px]"
                >
                  <code className="shrink-0 font-mono text-[10.5px] text-ink-3">{c.short_oid}</code>
                  <span className="min-w-0 flex-1 truncate text-ink">{c.subject}</span>
                  <span className="shrink-0 text-[10.5px] text-ink-3">{c.author_name}</span>
                </div>
              ))
            )}
            {bucket.commitsHasMore && bucket.commitsNextCursor && (
              <Button
                size="xs"
                variant="ghost"
                data-sc-commits-load-more
                loading={bucket.commitsLoading}
                onClick={() =>
                  void loadGitCommitLog(scopeId, {
                    cursor: bucket.commitsNextCursor,
                    limit: 15,
                    append: true,
                  })
                }
              >
                {t('search.loadMore')}
              </Button>
            )}
          </div>
        )}
      </div>
    </section>
  )
}
