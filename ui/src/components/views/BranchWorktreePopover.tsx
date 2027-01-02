// V38-UI-GIT-SEARCH Worktree-First Branch Switcher Popover (UX §2, INV-V38-GIT-01/02, R2 B3/B4/B5).
// - Worktrees pinned top, strictly scoped to same `common_dir_hash`; unbound worktrees honestly disabled (never fabricate scope_id).
// - Local branches below with active-Turn guard (all sessions on scopeId + daemon active_turn_count / destructive_git_blocked)
//   & git-check-ref-format inline validation + busy locking.
// - Dirty-worktree 3-choice prompt: Stash & switch | Try direct switch (abort on conflict) | Cancel.
// - ZERO `--force` / destructive discard wording; guides intentional discard to Source Control.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, ChevronDown, GitBranch, Plus, Search, X } from 'lucide-react'
import type { SessionId, WorkspaceScope, WorkspaceScopeId, WorktreeSummary } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { selectGitSearchBucket, validateGitBranchName } from '@/stores/gitSearchSlice'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'

export interface BranchWorktreePopoverProps {
  sessionId: SessionId | null
  scopeId: WorkspaceScopeId | null
  workspace: WorkspaceScope
  isActiveTurnRunning: boolean
  hasUnsavedIdeDrafts: boolean
  onSaveAllDrafts: () => Promise<boolean>
  onOpenSourceControl: () => void
}

type NavEntry =
  | {
      kind: 'worktree'
      id: string
      worktreeId: string | null
      label: string
      sublabel: string
      targetScope: WorkspaceScope | null
      isCurrent: boolean
      isDirty: boolean
      unbound: boolean
      isSameScopeSwitch: boolean
    }
  | { kind: 'branch'; id: string; name: string; isCurrent: boolean; upstream: string | null }

export function BranchWorktreePopover({
  sessionId,
  scopeId,
  workspace,
  isActiveTurnRunning,
  hasUnsavedIdeDrafts,
  onSaveAllDrafts,
  onOpenSourceControl,
}: BranchWorktreePopoverProps) {
  const { t } = useTranslation()
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const ideGitStatusByScope = useAppStore((s) => s.ideGitStatusByScope)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const listGitBranches = useAppStore((s) => s.listGitBranches)
  const refreshGitWorkingStatus = useAppStore((s) => s.refreshGitWorkingStatus)
  const refreshWorktrees = useAppStore((s) => s.refreshWorktrees)
  const createManagedWorktree = useAppStore((s) => s.createManagedWorktree)
  const selectActiveWorktree = useAppStore((s) => s.selectActiveWorktree)
  const switchGitBranch = useAppStore((s) => s.switchGitBranch)
  const createGitBranch = useAppStore((s) => s.createGitBranch)
  const clearBranchSwitchNotice = useAppStore((s) => s.clearBranchSwitchNotice)
  const clearGitOpError = useAppStore((s) => s.clearGitOpError)
  const bindWorkspace = useAppStore((s) => s.bindWorkspace)

  const bucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const gitStatus = bucket.gitStatus ?? (scopeId ? (ideGitStatusByScope[scopeId] ?? null) : null)
  const isGitRepo = workspace.kind === 'git_repo' || Boolean(gitStatus?.branch || gitStatus?.head_oid)
  const branchName = gitStatus?.branch ?? (workspace.kind === 'git_repo' ? (workspace.branch ?? null) : null)
  const headOid = gitStatus?.head_oid ?? null
  const isUnbornRepo = isGitRepo && gitStatus != null && headOid == null
  const displayBranch = branchName
    ? isUnbornRepo
      ? t('ide.unbornBranchHint', { branch: branchName })
      : branchName
    : headOid
      ? headOid.slice(0, 7)
      : isGitRepo
        ? 'HEAD'
        : null

  const [open, setOpen] = useState(false)
  const [search, setSearch] = useState('')
  const [activeIndex, setActiveIndex] = useState(0)
  const [newWorktreeOpen, setNewWorktreeOpen] = useState(false)
  const [newWorktreeBranch, setNewWorktreeBranch] = useState('')
  const [newWorktreeError, setNewWorktreeError] = useState<string | null>(null)
  const [newBranchOpen, setNewBranchOpen] = useState(false)
  const [newBranchName, setNewBranchName] = useState('')
  const [newBranchError, setNewBranchError] = useState<string | null>(null)
  const [pendingBranch, setPendingBranch] = useState<string | null>(null)
  const [promptStage, setPromptStage] = useState<'none' | 'save_drafts' | 'dirty_tree'>('none')
  const [busy, setBusy] = useState(false)
  const searchInputRef = useRef<HTMLInputElement | null>(null)

  const isWorkingTreeDirty = (gitStatus?.entries?.length ?? 0) > 0

  // B5: Include daemon-reported worktree active_turn_count / destructive_git_blocked in guard.
  const scopeWorktrees: WorktreeSummary[] = useMemo(
    () => (scopeId ? (worktreesByScope[scopeId] ?? []).filter((w) => w.lifecycle.kind === 'active') : []),
    [scopeId, worktreesByScope],
  )
  const isDestructiveGitBlocked = useMemo(
    () =>
      isActiveTurnRunning ||
      scopeWorktrees.some(
        (w, idx) =>
          (w.is_current ?? idx === 0) &&
          ((w.active_turn_count ?? 0) > 0 || Boolean(w.destructive_git_blocked)),
      ),
    [isActiveTurnRunning, scopeWorktrees],
  )

  const isBusy = busy || bucket.gitOpBusy
  const effectiveSessionId = useMemo<SessionId | null>(() => {
    if (!scopeId) return sessionId
    const matchesScope = (s: { archived?: boolean; workspace?: WorkspaceScope } | undefined) =>
      Boolean(s && !s.archived && s.workspace && s.workspace.kind !== 'unbound' && s.workspace.scope_id === scopeId)
    const currentSummary = sessionId
      ? (snapshots[sessionId]?.summary ?? sessions.find((s) => s.session_id === sessionId))
      : undefined
    if (!currentSummary) return sessionId
    if (matchesScope(currentSummary)) return sessionId
    const matching = sessions.find((s) => matchesScope(s))
    return matching?.session_id ?? null
  }, [sessionId, scopeId, sessions, snapshots])
  const [scopeMismatchNotice, setScopeMismatchNotice] = useState<string | null>(null)

  useEffect(() => {
    if (!open || !scopeId || !isGitRepo) return
    void Promise.all([
      refreshGitWorkingStatus(scopeId),
      listGitBranches(scopeId),
      refreshWorktrees(scopeId),
    ])
    requestAnimationFrame(() => searchInputRef.current?.focus())
  }, [open, scopeId, isGitRepo, refreshGitWorkingStatus, listGitBranches, refreshWorktrees])

  const worktreeItems = useMemo<Extract<NavEntry, { kind: 'worktree' }>[]>(() => {
    if (!scopeId) return []
    const out: Extract<NavEntry, { kind: 'worktree' }>[] = []
    const seenIds = new Set<string>()

    // B4: Strictly filter boundWorkspaces to the SAME repository (`common_dir_hash`).
    const currentCommonDirHash =
      workspace.kind === 'git_repo' && workspace.common_dir_hash ? workspace.common_dir_hash : null
    const sameRepoBound = currentCommonDirHash
      ? boundWorkspaces.filter(
          (bw): bw is Extract<WorkspaceScope, { kind: 'git_repo' }> =>
            bw.kind === 'git_repo' && bw.common_dir_hash === currentCommonDirHash,
        )
      : []

    const seenWorktreeIds = new Set<string>()
    for (const [idx, wt] of scopeWorktrees.entries()) {
      if (seenWorktreeIds.has(wt.worktree_id)) continue
      seenWorktreeIds.add(wt.worktree_id)
      const isCurrentWt =
        wt.is_current != null
          ? Boolean(wt.is_current)
          : wt.worktree_id === scopeId || (wt.kind === 'shared_checkout' && idx === 0)
      const isBoundWt =
        isCurrentWt ||
        (wt.is_bound != null ? Boolean(wt.is_bound) : wt.kind === 'shared_checkout')
      const currentScopeObj =
        sameRepoBound.find((bw) => bw.scope_id === scopeId) ??
        (workspace.kind === 'git_repo' ? workspace : null)
      const boundMatch = isCurrentWt
        ? currentScopeObj
        : (sameRepoBound.find(
            (bw) =>
              bw.scope_id !== scopeId &&
              !seenIds.has(bw.scope_id) &&
              (bw.scope_id === wt.worktree_id ||
                (Boolean(bw.branch) && bw.branch === wt.branch_name) ||
                bw.display_name === wt.display_label),
          ) ?? null)

      const isSameScopeSwitch = !isCurrentWt && boundMatch === null && isBoundWt
      const itemId = isCurrentWt
        ? (boundMatch?.scope_id ?? scopeId)
        : boundMatch
          ? boundMatch.scope_id
          : isSameScopeSwitch
            ? wt.worktree_id
            : `unbound:${wt.worktree_id}`
      if (boundMatch) seenIds.add(boundMatch.scope_id)
      const isCurrent = isCurrentWt || Boolean(boundMatch && boundMatch.scope_id === scopeId)
      const wtBucket = boundMatch ? gitSearchByScope[boundMatch.scope_id] : undefined
      const isDirty = isCurrent
        ? isWorkingTreeDirty || hasUnsavedIdeDrafts
        : Boolean((wtBucket?.gitStatus?.entries?.length ?? 0) > 0)
      out.push({
        kind: 'worktree',
        id: itemId,
        worktreeId: wt.worktree_id,
        label: wt.branch_name,
        sublabel: wt.display_label,
        targetScope: boundMatch ?? (isSameScopeSwitch ? currentScopeObj : null),
        isCurrent,
        isDirty,
        unbound: !isBoundWt && boundMatch === null,
        isSameScopeSwitch,
      })
    }

    // B4: Include sibling worktrees from the SAME repo only (`common_dir_hash` match).
    for (const bw of sameRepoBound) {
      if (seenIds.has(bw.scope_id)) continue
      seenIds.add(bw.scope_id)
      const isCurrent = bw.scope_id === scopeId
      const bwBucket = gitSearchByScope[bw.scope_id]
      out.push({
        kind: 'worktree',
        id: bw.scope_id,
        worktreeId: null,
        label: bw.branch ?? bw.display_name,
        sublabel: bw.display_name,
        targetScope: bw,
        isCurrent,
        isDirty: isCurrent
          ? isWorkingTreeDirty || hasUnsavedIdeDrafts
          : Boolean((bwBucket?.gitStatus?.entries?.length ?? 0) > 0),
        unbound: false,
        isSameScopeSwitch: false,
      })
    }

    const q = search.trim().toLowerCase()
    if (!q) return out
    return out.filter(
      (item) => item.label.toLowerCase().includes(q) || item.sublabel.toLowerCase().includes(q),
    )
  }, [
    scopeId,
    scopeWorktrees,
    boundWorkspaces,
    workspace,
    gitSearchByScope,
    isWorkingTreeDirty,
    hasUnsavedIdeDrafts,
    search,
  ])

  const branchItems = useMemo<Extract<NavEntry, { kind: 'branch' }>[]>(() => {
    const q = search.trim().toLowerCase()
    return bucket.branches
      .filter((b) => !b.is_remote)
      .filter((b) => !q || b.name.toLowerCase().includes(q))
      .map((b) => ({
        kind: 'branch',
        id: b.name,
        name: b.name,
        isCurrent: Boolean(b.is_current || (branchName && b.name === branchName)),
        upstream: b.upstream ?? null,
      }))
  }, [bucket.branches, branchName, search])

  const allNavItems = useMemo<NavEntry[]>(() => [...worktreeItems, ...branchItems], [worktreeItems, branchItems])
  const safeActiveIndex = allNavItems.length === 0 ? 0 : Math.min(activeIndex, allNavItems.length - 1)

  const isWorktreeCapsule = worktreeItems.some((w) => w.isCurrent)

  const runBranchSwitch = async (targetBranch: string, stashDirty: boolean) => {
    if (!scopeId) return
    if (!effectiveSessionId) {
      setScopeMismatchNotice(t('git.branchSwitchUnauthorizedRebind'))
      return
    }
    setScopeMismatchNotice(null)
    const outcome = await switchGitBranch(effectiveSessionId, scopeId, targetBranch, stashDirty)
    if (outcome.ok) {
      setPendingBranch(null)
      setPromptStage('none')
      setOpen(false)
    }
  }

  const executeBranchSwitch = async (targetBranch: string, stashDirty: boolean) => {
    if (!scopeId || isBusy) return
    setBusy(true)
    try {
      await runBranchSwitch(targetBranch, stashDirty)
    } finally {
      setBusy(false)
    }
  }

  const handleSelectBranch = (targetBranch: string, isCurrent: boolean) => {
    if (isCurrent || isDestructiveGitBlocked || isBusy || !scopeId) return
    if (!effectiveSessionId) {
      setScopeMismatchNotice(t('git.branchSwitchUnauthorizedRebind'))
      return
    }
    setScopeMismatchNotice(null)
    clearBranchSwitchNotice(scopeId)
    if (hasUnsavedIdeDrafts) {
      setPendingBranch(targetBranch)
      setPromptStage('save_drafts')
      return
    }
    if (isWorkingTreeDirty) {
      setPendingBranch(targetBranch)
      setPromptStage('dirty_tree')
      return
    }
    void executeBranchSwitch(targetBranch, false)
  }

  const executeSelectActiveWorktree = async (targetScopeId: WorkspaceScopeId, targetWorktreeId: string) => {
    if (isBusy || isDestructiveGitBlocked) return
    setBusy(true)
    try {
      const selected = await selectActiveWorktree(targetScopeId, targetWorktreeId)
      if (selected) setOpen(false)
    } finally {
      setBusy(false)
    }
  }

  const handleSelectWorktree = (item: Extract<NavEntry, { kind: 'worktree' }>) => {
    if (item.unbound) return
    if (item.isCurrent) {
      setOpen(false)
      return
    }
    if (item.isSameScopeSwitch) {
      if (!scopeId || !item.worktreeId || isDestructiveGitBlocked || isBusy) return
      void executeSelectActiveWorktree(scopeId, item.worktreeId)
      return
    }
    if (!sessionId || !item.targetScope) {
      setOpen(false)
      return
    }
    // Switching worktree ONLY switches bound `workspace_scope_id` — NEVER triggers `SwitchGitBranch`
    // and preserves old worktree's unsaved IDE drafts via `INV-V38-IDE-03`!
    void bindWorkspace(sessionId, item.targetScope)
    setOpen(false)
  }

  const handleActivateNavItem = (item: NavEntry) => {
    if (item.kind === 'worktree') handleSelectWorktree(item)
    else handleSelectBranch(item.name, item.isCurrent)
  }

  const handleCreateWorktreeSubmit = async () => {
    if (!scopeId || isBusy || isDestructiveGitBlocked) return
    const check = validateGitBranchName(newWorktreeBranch)
    if (!check.ok) {
      setNewWorktreeError(t(check.errorKey))
      return
    }
    setNewWorktreeError(null)
    setBusy(true)
    try {
      const created = await createManagedWorktree(scopeId, check.name, branchName ?? 'main')
      if (created) {
        setNewWorktreeBranch('')
        setNewWorktreeOpen(false)
      }
    } finally {
      setBusy(false)
    }
  }

  const handleCreateBranchSubmit = async () => {
    if (!scopeId || isBusy || isDestructiveGitBlocked) return
    if (!effectiveSessionId) {
      setScopeMismatchNotice(t('git.branchSwitchUnauthorizedRebind'))
      return
    }
    const check = validateGitBranchName(newBranchName)
    if (!check.ok) {
      setNewBranchError(t(check.errorKey))
      return
    }
    setNewBranchError(null)
    setScopeMismatchNotice(null)
    setBusy(true)
    try {
      const created = await createGitBranch(effectiveSessionId, scopeId, check.name, null, true)
      if (created) {
        setNewBranchName('')
        setNewBranchOpen(false)
        setOpen(false)
      }
    } finally {
      setBusy(false)
    }
  }

  if (!isGitRepo || !displayBranch) {
    return (
      <span
        data-ide-status-non-git
        aria-disabled="true"
        className="inline-flex h-[22px] min-w-0 items-center gap-1 px-1 text-ink-3 opacity-75"
      >
        <GitBranch className="size-3 shrink-0 opacity-60" aria-hidden="true" />
        <span className="truncate">{t('ide.nonGitRepo')}</span>
      </span>
    )
  }

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next)
        if (!next) {
          setPendingBranch(null)
          setPromptStage('none')
          setNewBranchOpen(false)
          setNewBranchError(null)
          setNewWorktreeOpen(false)
          setNewWorktreeError(null)
        }
      }}
    >
      <Tooltip>
        <TooltipTrigger asChild>
          <PopoverTrigger asChild>
            <button
              type="button"
              data-ide-status-branch
              data-branch-switcher-trigger
              aria-haspopup="dialog"
              aria-expanded={open}
              className="hx-focus inline-flex h-[22px] min-w-0 max-w-[200px] cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1.5 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
            >
              <GitBranch className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
              <span className="truncate font-mono">{displayBranch}</span>
              {isWorktreeCapsule && (
                <span className="shrink-0 rounded-[4px] bg-hover-2 px-1 py-px font-mono text-[9.5px] text-ink-2">
                  wt
                </span>
              )}
              <ChevronDown className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
            </button>
          </PopoverTrigger>
        </TooltipTrigger>
        <TooltipContent side="top">{displayBranch}</TooltipContent>
      </Tooltip>

      <PopoverContent
        align="start"
        side="top"
        sideOffset={6}
        data-slot="branch-worktree-popover"
        className="flex max-h-[360px] w-[300px] flex-col gap-2 overflow-hidden p-2"
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' && promptStage === 'none') {
            e.preventDefault()
            if (allNavItems.length > 0) {
              setActiveIndex((i) => (Math.min(i, allNavItems.length - 1) + 1) % allNavItems.length)
            }
          } else if (e.key === 'ArrowUp' && promptStage === 'none') {
            e.preventDefault()
            if (allNavItems.length > 0) {
              setActiveIndex((i) => (Math.min(i, allNavItems.length - 1) - 1 + allNavItems.length) % allNavItems.length)
            }
          } else if (e.key === 'Enter' && promptStage === 'none' && !newBranchOpen && !newWorktreeOpen) {
            const item = allNavItems[safeActiveIndex]
            if (item) {
              e.preventDefault()
              handleActivateNavItem(item)
            }
          }
        }}
      >
        {/* Top Filter */}
        <Input
          ref={searchInputRef}
          data-branch-search-input
          value={search}
          onChange={(e) => {
            setSearch(e.target.value)
            setActiveIndex(0)
          }}
          aria-label={t('git.branchSearchPlaceholder')}
          placeholder={t('git.branchSearchPlaceholder')}
          leading={<Search className="size-3 text-ink-3" />}
          className="h-7 shrink-0 text-[11.5px]"
        />

        {/* Active Turn / Daemon Guard */}
        {isDestructiveGitBlocked && (
          <div
            role="status"
            data-branch-active-turn-guard
            className="shrink-0 rounded-[var(--r-xs)] bg-inset px-2 py-1.5 text-[11px] text-ink-2 ring-1 ring-line-soft"
          >
            {t('git.branchSwitchDisabledActiveTurn')}
          </div>
        )}

        {/* Branch Switch / Git Op Notice (conflict abort / stash kept / localized error) */}
        {(() => {
          const activeBannerMessage =
            scopeMismatchNotice ??
            (bucket.branchSwitchNotice
              ? /^unauthorized$/i.test(bucket.branchSwitchNotice.message.trim())
                ? t('git.branchSwitchUnauthorizedRebind')
                : bucket.branchSwitchNotice.kind === 'error'
                  ? formatProtocolErrorMessage({
                      code: 'internal',
                      message: bucket.branchSwitchNotice.message,
                      retryable: false,
                      recovery_action: { kind: 'none' },
                    })
                  : bucket.branchSwitchNotice.message
              : bucket.gitOpError?.message ?? null)
          if (!activeBannerMessage) return null
          const activeBannerKind = scopeMismatchNotice
            ? 'error'
            : bucket.branchSwitchNotice?.kind ?? (bucket.gitOpError ? 'error' : undefined)
          return (
            <div
              role="alert"
              data-branch-switch-notice={activeBannerKind}
              data-branch-error-code={bucket.gitOpError?.code ?? undefined}
              className="flex shrink-0 items-start justify-between gap-2 rounded-[var(--r-xs)] border-l-2 border-l-[var(--orange)] bg-inset px-2 py-1.5 text-[11px] text-ink"
            >
              <div className="min-w-0 flex-1">
                <p className="break-words">{activeBannerMessage}</p>
                {!scopeMismatchNotice && bucket.branchSwitchNotice?.stashRef && (
                  <code data-branch-stash-ref className="mt-0.5 block font-mono text-[10.5px] text-ink-2">
                    {bucket.branchSwitchNotice.stashRef}
                  </code>
                )}
              </div>
              <IconButton
                size="sm"
                data-branch-error-dismiss=""
                label={t('common.dismiss')}
                onClick={() => {
                  setScopeMismatchNotice(null)
                  if (scopeId) clearGitOpError(scopeId)
                }}
                className="size-5 shrink-0"
              >
                <X className="size-3" />
              </IconButton>
            </div>
          )
        })()}

        {/* B3: Unsaved Drafts Prompt -> strictly checks saved & refreshes git status before proceeding */}
        {promptStage === 'save_drafts' && pendingBranch && (
          <div
            data-branch-save-drafts-prompt
            className="flex shrink-0 flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 text-[11.5px] ring-1 ring-line"
          >
            <p className="font-medium text-ink">
              {t('git.branchUnsavedDraftsTitle', { branch: pendingBranch })}
            </p>
            <div className="flex flex-col gap-1">
              <Button
                size="xs"
                variant="primary"
                data-branch-save-drafts-btn
                disabled={isBusy}
                loading={isBusy}
                onClick={async () => {
                  if (!scopeId || isBusy) return
                  setBusy(true)
                  try {
                    const saved = await onSaveAllDrafts()
                    if (!saved) return
                    const freshStatus = await refreshGitWorkingStatus(scopeId)
                    // R2-B1: Fail closed if git working status could not be refreshed (RPC error / superseded / reconnect).
                    if (!freshStatus) return
                    const stillDirty = (freshStatus.entries?.length ?? 0) > 0
                    if (stillDirty) {
                      setPromptStage('dirty_tree')
                    } else {
                      await runBranchSwitch(pendingBranch, false)
                    }
                  } finally {
                    setBusy(false)
                  }
                }}
              >
                {t('git.branchSaveDraftsContinue')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                disabled={isBusy}
                onClick={() => {
                  setPendingBranch(null)
                  setPromptStage('none')
                }}
              >
                {t('common.cancel')}
              </Button>
            </div>
          </div>
        )}

        {/* INV-V38-GIT-01 Safe 3-Choice Dirty Worktree Prompt (ZERO --force!) */}
        {promptStage === 'dirty_tree' && pendingBranch && (
          <div
            data-branch-dirty-prompt
            className="flex shrink-0 flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 text-[11.5px] ring-1 ring-line"
          >
            <p className="font-medium text-ink">
              {t('git.branchDirtyPromptTitle', { branch: pendingBranch })}
            </p>
            <div className="flex flex-col gap-1">
              <Button
                size="xs"
                variant="primary"
                data-branch-dirty-stash
                disabled={isBusy}
                onClick={() => void executeBranchSwitch(pendingBranch, true)}
              >
                {t('git.branchDirtyStashAndSwitch')}
              </Button>
              <Button
                size="xs"
                variant="default"
                data-branch-dirty-direct
                disabled={isBusy}
                onClick={() => void executeBranchSwitch(pendingBranch, false)}
              >
                {t('git.branchDirtyTryDirect')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                data-branch-dirty-cancel
                disabled={isBusy}
                onClick={() => {
                  setPendingBranch(null)
                  setPromptStage('none')
                }}
              >
                {t('common.cancel')}
              </Button>
            </div>
            <button
              type="button"
              data-branch-dirty-open-sc
              onClick={() => {
                setOpen(false)
                onOpenSourceControl()
              }}
              className="hx-focus mt-0.5 cursor-pointer text-left text-[10.5px] text-ink-3 underline hover:text-ink"
            >
              {t('git.branchDirtyDiscardGuidance')}
            </button>
          </div>
        )}

        {/* Scrollable Sections: Worktrees (pinned top) -> Local Branches */}
        <div className="min-h-0 flex-1 overflow-y-auto pr-0.5">
          {/* Section 1: Worktrees (Pinned Top) */}
          <div data-branch-section="worktrees" className="mb-2 flex flex-col gap-0.5">
            <div className="flex items-center justify-between px-1.5 py-0.5 text-[10.5px] font-medium text-ink-3">
              <span>{t('git.popoverWorktreesHeading')}</span>
              <button
                type="button"
                data-branch-new-worktree-toggle
                disabled={isDestructiveGitBlocked || isBusy}
                title={isDestructiveGitBlocked ? t('git.branchSwitchDisabledActiveTurn') : undefined}
                onClick={() => {
                  setNewWorktreeOpen((v) => !v)
                  setNewWorktreeError(null)
                }}
                className="hx-focus inline-flex cursor-pointer items-center gap-0.5 rounded px-1 text-[10.5px] text-ink-2 hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-45"
              >
                <Plus className="size-3" />
                <span>{t('git.popoverNewWorktree')}</span>
              </button>
            </div>

            {newWorktreeOpen && scopeId && (
              <form
                className="mb-1 flex flex-col gap-1 px-1"
                onSubmit={(e) => {
                  e.preventDefault()
                  void handleCreateWorktreeSubmit()
                }}
              >
                <div className="flex items-center gap-1">
                  <Input
                    data-branch-new-worktree-input
                    value={newWorktreeBranch}
                    disabled={isBusy}
                    aria-invalid={Boolean(newWorktreeError)}
                    onChange={(e) => {
                      const val = e.target.value
                      setNewWorktreeBranch(val)
                      if (val.trim()) {
                        const res = validateGitBranchName(val)
                        setNewWorktreeError(res.ok ? null : t(res.errorKey))
                      } else {
                        setNewWorktreeError(null)
                      }
                    }}
                    placeholder={t('git.createBranchPlaceholder')}
                    className="h-6 flex-1 font-mono text-[11px]"
                  />
                  <Button
                    size="xs"
                    variant="primary"
                    type="submit"
                    data-branch-new-worktree-submit
                    loading={isBusy}
                    disabled={!newWorktreeBranch.trim() || Boolean(newWorktreeError) || isBusy || isDestructiveGitBlocked}
                  >
                    {t('common.confirm')}
                  </Button>
                </div>
                {newWorktreeError && (
                  <p role="alert" data-worktree-name-error className="px-0.5 text-[10.5px] text-red-ink">
                    {newWorktreeError}
                  </p>
                )}
              </form>
            )}

            {worktreeItems.map((wt, idx) => {
              const isActive = idx === safeActiveIndex
              const isTurnDisabled = wt.isSameScopeSwitch && (isDestructiveGitBlocked || isBusy)
              const isRowDisabled = wt.unbound || isTurnDisabled
              return (
                <button
                  key={wt.id}
                  type="button"
                  data-branch-worktree-item={wt.id}
                  data-branch-worktree-unbound={wt.unbound ? 'true' : undefined}
                  disabled={isRowDisabled}
                  title={
                    wt.unbound
                      ? t('git.worktreeBindRequiredHint')
                      : wt.isSameScopeSwitch && isDestructiveGitBlocked
                        ? t('git.worktreeSwitchDisabledActiveTurn')
                        : undefined
                  }
                  onMouseEnter={() => {
                    if (!isRowDisabled) setActiveIndex(idx)
                  }}
                  onClick={() => handleSelectWorktree(wt)}
                  className={[
                    'hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[6px] px-2 py-1.5 text-left text-[12px] transition-colors disabled:cursor-not-allowed disabled:opacity-50',
                    isActive && !isRowDisabled ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <GitBranch className="size-3 shrink-0 text-ink-3" />
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate font-mono text-[11.5px] font-medium text-ink">{wt.label}</span>
                    <span className="truncate font-mono text-[10.5px] text-ink-3">
                      {wt.unbound ? t('git.worktreeBindRequiredHint') : wt.sublabel}
                    </span>
                  </div>
                  {wt.isDirty && !wt.unbound && (
                    <span
                      data-worktree-dirty-dot
                      aria-label={t('git.dirtyIndicator')}
                      className="size-[5px] shrink-0 rounded-full bg-ink-3"
                    />
                  )}
                  {wt.isCurrent && <Check className="size-3.5 shrink-0 text-ink" />}
                </button>
              )
            })}
          </div>

          {/* Section 2: Local Branches */}
          <div data-branch-section="branches" className="flex flex-col gap-0.5 border-t border-line-soft pt-1.5">
            <div className="flex items-center justify-between px-1.5 py-0.5 text-[10.5px] font-medium text-ink-3">
              <span>{t('git.popoverLocalBranchesHeading')}</span>
              <button
                type="button"
                data-branch-new-branch-toggle
                disabled={isDestructiveGitBlocked || isBusy}
                title={isDestructiveGitBlocked ? t('git.branchSwitchDisabledActiveTurn') : undefined}
                onClick={() => {
                  setNewBranchOpen((v) => !v)
                  setNewBranchError(null)
                }}
                className="hx-focus inline-flex cursor-pointer items-center gap-0.5 rounded px-1 text-[10.5px] text-ink-2 hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-45"
              >
                <Plus className="size-3" />
                <span>{t('git.popoverNewBranch')}</span>
              </button>
            </div>

            {newBranchOpen && sessionId && scopeId && (
              <form
                className="mb-1 flex flex-col gap-1 px-1"
                onSubmit={(e) => {
                  e.preventDefault()
                  void handleCreateBranchSubmit()
                }}
              >
                <div className="flex items-center gap-1">
                  <Input
                    data-branch-new-branch-input
                    value={newBranchName}
                    disabled={isBusy}
                    aria-invalid={Boolean(newBranchError)}
                    onChange={(e) => {
                      const val = e.target.value
                      setNewBranchName(val)
                      if (val.trim()) {
                        const res = validateGitBranchName(val)
                        setNewBranchError(res.ok ? null : t(res.errorKey))
                      } else {
                        setNewBranchError(null)
                      }
                    }}
                    placeholder={t('git.newBranchPlaceholder')}
                    className="h-6 flex-1 font-mono text-[11px]"
                  />
                  <Button
                    size="xs"
                    variant="primary"
                    type="submit"
                    data-branch-new-branch-submit
                    loading={isBusy}
                    disabled={!newBranchName.trim() || Boolean(newBranchError) || isBusy || isDestructiveGitBlocked}
                  >
                    {t('common.confirm')}
                  </Button>
                </div>
                {newBranchError && (
                  <p role="alert" data-branch-name-error className="px-0.5 text-[10.5px] text-red-ink">
                    {newBranchError}
                  </p>
                )}
              </form>
            )}

            {branchItems.map((br, idx) => {
              const globalIdx = worktreeItems.length + idx
              const isActive = globalIdx === safeActiveIndex
              return (
                <button
                  key={br.name}
                  type="button"
                  data-branch-local-item={br.name}
                  disabled={!br.isCurrent && (isDestructiveGitBlocked || isBusy)}
                  title={!br.isCurrent && isDestructiveGitBlocked ? t('git.branchSwitchDisabledActiveTurn') : undefined}
                  onMouseEnter={() => setActiveIndex(globalIdx)}
                  onClick={() => handleSelectBranch(br.name, br.isCurrent)}
                  className={[
                    'hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[6px] px-2 py-1.5 text-left text-[12px] transition-colors disabled:cursor-not-allowed disabled:opacity-45',
                    isActive ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <GitBranch className="size-3 shrink-0 text-ink-3" />
                  <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]">{br.name}</span>
                  {br.isCurrent && <Check className="size-3.5 shrink-0 text-ink" />}
                </button>
              )
            })}
          </div>
        </div>
      </PopoverContent>
    </Popover>
  )
}
