// V38-UI-GIT-SEARCH: Scope-bucketed Working-Tree Git, QuickOpen, Workspace Code Search & Diagnostics slice.
// Every workspace's Git status, diffs, branches, commits, stashes, drafts, search hits, and diagnostics
// live in an isolated `WorkspaceScopeId` bucket with monotonic request-seq guards so switching worktrees
// or issuing rapid queries never mixes or overwrites state with stale responses.
import type {
  CommandResponse,
  DiffFileEntry,
  GitBranchEntry,
  GitBranchSwitchResult,
  GitCommitDraft,
  GitCommitEntry,
  GitStashEntry,
  GitStashOp,
  GitSyncOp,
  GitWorkingStatus,
  QuickOpenFileHit,
  SessionId,
  Sha256Hex,
  WorkspaceCodeMatch,
  WorkspaceDiagnosticsSnapshot,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import {
  formatBranchSwitchError,
  formatProtocolErrorMessage,
  isBranchAlreadyInWorktreeError,
} from '@/lib/formatProtocolError'
import { validateSafeFindRegex } from '@/components/views/ide/regexSafety'
import {
  normalizeProtocolError,
  type HexClient,
  type StreamSubscriptionHandle,
} from '@/transport/client'
import { requireNativeCommand } from '@/transport/nativeCommandRouting'
import { upsertRecordWithLru } from './streamDeltaCoalescer'
import { computeWorkspaceCheckoutSig, type IdeWorkspaceSlice } from './ideWorkspaceSlice'
import type { WorktreeGitHubSlice } from './worktreeGitHubSlice'
import type { WorkbenchIdeExtensions } from './workbenchSlice'
import type { W3Slice, W3SliceHost } from './w3Types'

export const MAX_GIT_SEARCH_SCOPES = 3 as const

export interface BranchSwitchNotice {
  kind: 'conflict' | 'stash_kept' | 'error'
  message: string
  stashRef?: string | null
}

export type GitOpErrorSurface = 'source_control' | 'worktree'

export interface GitOpErrorRecord {
  op: string
  message: string
  code?: string | null
  surface?: GitOpErrorSurface
}

export interface GitSearchScopeBucket {
  gitStatus: GitWorkingStatus | null
  gitStatusLoading: boolean
  gitStatusError: string | null
  gitOpError: GitOpErrorRecord | null
  gitOpBusy: boolean
  gitBusyOp: string | null
  workingDiffByKey: Record<string, DiffFileEntry | null>
  branches: GitBranchEntry[]
  branchesLoading: boolean
  commits: GitCommitEntry[]
  commitsNextCursor: string | null
  commitsHasMore: boolean
  commitsLoading: boolean
  stashes: GitStashEntry[]
  stashesLoading: boolean
  commitDraftMessage: string
  commitAmend: boolean
  commitDraftSuggestion: GitCommitDraft | null
  draftingCommitIntent: boolean
  branchSwitchNotice: BranchSwitchNotice | null
  quickOpenQuery: string
  quickOpenHits: QuickOpenFileHit[]
  quickOpenIndexedFiles: number
  quickOpenLoading: boolean
  codeSearchQuery: string
  codeSearchIsRegex: boolean
  codeSearchCaseSensitive: boolean
  codeSearchIncludeGlob: string
  codeSearchExcludeGlob: string
  codeSearchMatches: WorkspaceCodeMatch[]
  codeSearchTruncated: boolean
  codeSearchElapsedMs: number | null
  codeSearchLoading: boolean
  codeSearchError: string | null
  diagnostics: WorkspaceDiagnosticsSnapshot | null
  diagnosticsLoading: boolean
}

export interface SearchWorkspaceCodeOptions {
  query: string
  isRegex?: boolean
  caseSensitive?: boolean
  includeGlob?: string | null
  excludeGlob?: string | null
  maxMatches?: number | null
}

export interface SwitchGitBranchOutcome {
  ok: boolean
  result?: GitBranchSwitchResult
  conflict?: boolean
  stashRef?: string | null
  errorMessage?: string
}

export interface GitSearchSlice {
  gitSearchByScope: Record<string, GitSearchScopeBucket>
  ideJumpColTarget: { path: string; line: number; col?: number; nonce: number } | null

  refreshGitWorkingStatus: (scopeId: WorkspaceScopeId) => Promise<GitWorkingStatus | null>
  loadGitWorkingDiff: (scopeId: WorkspaceScopeId, relPath: string, staged: boolean) => Promise<DiffFileEntry | null>
  listGitBranches: (scopeId: WorkspaceScopeId, limit?: number | null) => Promise<GitBranchEntry[]>
  loadGitCommitLog: (
    scopeId: WorkspaceScopeId,
    opts?: { cursor?: string | null; limit?: number | null; append?: boolean },
  ) => Promise<GitCommitEntry[]>
  listGitStashes: (scopeId: WorkspaceScopeId) => Promise<GitStashEntry[]>
  stageGitPaths: (scopeId: WorkspaceScopeId, relPaths: string[]) => Promise<boolean>
  unstageGitPaths: (scopeId: WorkspaceScopeId, relPaths: string[]) => Promise<boolean>
  applyGitHunkIndex: (
    scopeId: WorkspaceScopeId,
    relPath: string,
    hunkPatch: string,
    reverse: boolean,
    expectedFileSha256: Sha256Hex,
  ) => Promise<boolean>
  discardGitWorkingPaths: (
    scopeId: WorkspaceScopeId,
    relPaths: string[],
    includeUntracked: boolean,
  ) => Promise<boolean>
  createGitCommit: (
    scopeId: WorkspaceScopeId,
    message: string,
    amend?: boolean,
    skipHooks?: boolean,
  ) => Promise<GitCommitEntry | null>
  runGitStashOp: (scopeId: WorkspaceScopeId, op: GitStashOp) => Promise<boolean>
  runGitSyncOp: (scopeId: WorkspaceScopeId, op: GitSyncOp) => Promise<boolean>
  draftGitCommitIntent: (scopeId: WorkspaceScopeId) => Promise<GitCommitDraft | null>
  switchGitBranch: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    branchName: string,
    stashDirty: boolean,
  ) => Promise<SwitchGitBranchOutcome>
  createGitBranch: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    branchName: string,
    startPoint?: string | null,
    checkout?: boolean,
  ) => Promise<GitBranchEntry | null>
  setGitCommitDraftMessage: (scopeId: WorkspaceScopeId, message: string) => void
  setGitCommitAmend: (scopeId: WorkspaceScopeId, amend: boolean) => void
  clearBranchSwitchNotice: (scopeId: WorkspaceScopeId) => void
  setGitOpError: (scopeId: WorkspaceScopeId, error: GitOpErrorRecord | null) => void
  clearGitOpError: (scopeId: WorkspaceScopeId) => void

  quickOpenFiles: (
    scopeId: WorkspaceScopeId,
    query: string,
    activeSessionId?: SessionId | null,
    limit?: number | null,
  ) => Promise<QuickOpenFileHit[]>
  searchWorkspaceCode: (
    scopeId: WorkspaceScopeId,
    opts: SearchWorkspaceCodeOptions,
  ) => Promise<WorkspaceCodeMatch[]>
  refreshWorkspaceDiagnostics: (scopeId: WorkspaceScopeId) => Promise<WorkspaceDiagnosticsSnapshot | null>
  subscribeWorkspaceDiagnostics: (scopeId: WorkspaceScopeId) => Promise<void>
  unsubscribeWorkspaceDiagnostics: () => Promise<void>
  openFileAtLocation: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relPath: string,
    line: number,
    col?: number,
  ) => Promise<boolean>
  resetGitSearchState: () => void
}

export type GitSearchSliceHost = W3Slice &
  W3SliceHost &
  WorkbenchIdeExtensions &
  IdeWorkspaceSlice &
  WorktreeGitHubSlice &
  GitSearchSlice & {
    client: HexClient
    activeSessionId: SessionId | null
  }

export function createEmptyGitSearchBucket(): GitSearchScopeBucket {
  return {
    gitStatus: null,
    gitStatusLoading: false,
    gitStatusError: null,
    gitOpError: null,
    gitOpBusy: false,
    gitBusyOp: null,
    workingDiffByKey: {},
    branches: [],
    branchesLoading: false,
    commits: [],
    commitsNextCursor: null,
    commitsHasMore: false,
    commitsLoading: false,
    stashes: [],
    stashesLoading: false,
    commitDraftMessage: '',
    commitAmend: false,
    commitDraftSuggestion: null,
    draftingCommitIntent: false,
    branchSwitchNotice: null,
    quickOpenQuery: '',
    quickOpenHits: [],
    quickOpenIndexedFiles: 0,
    quickOpenLoading: false,
    codeSearchQuery: '',
    codeSearchIsRegex: false,
    codeSearchCaseSensitive: false,
    codeSearchIncludeGlob: '',
    codeSearchExcludeGlob: '',
    codeSearchMatches: [],
    codeSearchTruncated: false,
    codeSearchElapsedMs: null,
    codeSearchLoading: false,
    codeSearchError: null,
    diagnostics: null,
    diagnosticsLoading: false,
  }
}

/** N1: Frozen empty bucket singleton so cache misses never allocate per render or bust useMemo. */
export const EMPTY_GIT_SEARCH_BUCKET: GitSearchScopeBucket = Object.freeze(createEmptyGitSearchBucket())

export function selectGitSearchBucket(
  byScope: Record<string, GitSearchScopeBucket>,
  scopeId: WorkspaceScopeId | null | undefined,
): GitSearchScopeBucket {
  if (!scopeId) return EMPTY_GIT_SEARCH_BUCKET
  return byScope[scopeId] ?? EMPTY_GIT_SEARCH_BUCKET
}

export type GitBranchNameValidationResult =
  | { ok: true; name: string }
  | { ok: false; errorKey: 'git.branchNameEmpty' | 'git.branchNameInvalid' }

/**
 * Pure git-check-ref-format branch name validator (B5).
 * Rejects empty, >128 chars, leading '-', '/', '.', trailing '/', '.', '.lock',
 * '..', '//', '@{', '@', '\\', whitespace, ASCII controls, and git ref specials (~ ^ : ? * [).
 */
export function validateGitBranchName(raw: string): GitBranchNameValidationResult {
  const name = raw.trim()
  if (!name) return { ok: false, errorKey: 'git.branchNameEmpty' }
  if (name.length > 128) return { ok: false, errorKey: 'git.branchNameInvalid' }
  if (name === '@') return { ok: false, errorKey: 'git.branchNameInvalid' }
  if (name.startsWith('-') || name.startsWith('/') || name.startsWith('.')) {
    return { ok: false, errorKey: 'git.branchNameInvalid' }
  }
  if (name.endsWith('/') || name.endsWith('.') || name.endsWith('.lock')) {
    return { ok: false, errorKey: 'git.branchNameInvalid' }
  }
  if (
    name.includes('..') ||
    name.includes('//') ||
    name.includes('@{') ||
    name.includes('\\') ||
    /[\s~^:?*[\]]/.test(name)
  ) {
    return { ok: false, errorKey: 'git.branchNameInvalid' }
  }
  for (let i = 0; i < name.length; i += 1) {
    const code = name.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return { ok: false, errorKey: 'git.branchNameInvalid' }
  }
  const segments = name.split('/')
  if (segments.some((seg) => !seg || seg.startsWith('.') || seg.endsWith('.') || seg.endsWith('.lock'))) {
    return { ok: false, errorKey: 'git.branchNameInvalid' }
  }
  return { ok: true, name }
}

function extractStashRef(details?: string | null, message?: string | null): string | null {
  for (const text of [details, message]) {
    if (!text) continue
    const match = /stash@\{\d+\}/.exec(text)
    if (match) return match[0]
  }
  return null
}

export function createGitSearchSlice<T extends GitSearchSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): GitSearchSlice {
  const reqSeq = new Map<string, number>()
  const busyScopes = new Set<WorkspaceScopeId>()
  let jumpSeq = 0
  let diagSubHandle: StreamSubscriptionHandle | null = null
  let diagSubScopeId: WorkspaceScopeId | null = null
  let diagSubToken = 0

  const nextJumpNonce = (a?: number | null, b?: number | null): number => {
    jumpSeq = Math.max(jumpSeq, a ?? 0, b ?? 0) + 1
    return jumpSeq
  }

  const nextSeq = (key: string): number => {
    const n = (reqSeq.get(key) ?? 0) + 1
    reqSeq.set(key, n)
    return n
  }
  const isCurrentSeq = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && reqSeq.get(key) === seq

  const patchBucket = (
    scopeId: WorkspaceScopeId,
    updater: (prev: GitSearchScopeBucket) => GitSearchScopeBucket,
  ) => {
    set((s) => {
      const prev = s.gitSearchByScope[scopeId] ?? createEmptyGitSearchBucket()
      return {
        gitSearchByScope: upsertRecordWithLru(
          s.gitSearchByScope,
          scopeId,
          updater(prev),
          MAX_GIT_SEARCH_SCOPES,
        ),
      } as Partial<T>
    })
  }

  const runScopedWrite = async <R>(
    scopeId: WorkspaceScopeId,
    opLabel: string,
    fallback: R,
    fn: () => Promise<R>,
  ): Promise<R> => {
    if (busyScopes.has(scopeId)) return fallback
    busyScopes.add(scopeId)
    patchBucket(scopeId, (b) => ({ ...b, gitOpBusy: true, gitBusyOp: opLabel, gitOpError: null }))
    try {
      return await fn()
    } finally {
      busyScopes.delete(scopeId)
      patchBucket(scopeId, (b) => ({ ...b, gitOpBusy: false, gitBusyOp: null }))
    }
  }

  const refreshLoadedWorkingDiffs = async (
    scopeId: WorkspaceScopeId,
    affectedPaths?: readonly string[],
  ): Promise<void> => {
    const bucket = get().gitSearchByScope[scopeId]
    if (!bucket) return
    const loadedKeys = Object.keys(bucket.workingDiffByKey)
    if (loadedKeys.length === 0) return
    const filterSet = affectedPaths && affectedPaths.length > 0 ? new Set(affectedPaths) : null
    const targets: Array<{ relPath: string; staged: boolean }> = []
    for (const k of loadedKeys) {
      const sep = k.lastIndexOf(':')
      if (sep <= 0) continue
      const relPath = k.slice(0, sep)
      const staged = k.slice(sep + 1) === 'staged'
      if (!filterSet || filterSet.has(relPath)) {
        targets.push({ relPath, staged })
      }
    }
    if (targets.length === 0) return
    await Promise.all(targets.map((item) => get().loadGitWorkingDiff(scopeId, item.relPath, item.staged)))
  }

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  const notifyWriteErr = (scopeId: WorkspaceScopeId, op: string, err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    const message = formatProtocolErrorMessage(pe)
    patchBucket(scopeId, (b) => ({
      ...b,
      gitOpError: { op, message, code: pe.code, surface: 'source_control' },
    }))
    get().pushToast({ tone: 'err', text: message, code: pe.code })
    return pe
  }

  const cleanupDiagSub = async () => {
    diagSubToken += 1
    const prev = diagSubHandle
    diagSubHandle = null
    diagSubScopeId = null
    if (prev) {
      await prev.unsubscribe().catch(() => {})
    }
  }

  return {
    gitSearchByScope: {},
    ideJumpColTarget: null,

    refreshGitWorkingStatus: async (scopeId) => {
      const client = get().client
      const key = `status:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, gitStatusLoading: true, gitStatusError: null }))
      try {
        const res = await client.query({ op: 'get_git_working_status', workspace_scope_id: scopeId })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'git_working_status') return null
        patchBucket(scopeId, (b) => ({
          ...b,
          gitStatus: res.status,
          gitStatusLoading: false,
          gitStatusError: null,
        }))
        const nextBranch = res.status.branch ?? null
        set((s) => {
          const patch: Partial<T> = {
            ideGitStatusByScope: { ...s.ideGitStatusByScope, [scopeId]: res.status },
          } as Partial<T>
          if (nextBranch !== null) {
            let boundChanged = false
            const nextBound = s.boundWorkspaces.map((ws) => {
              if (
                ws.kind === 'git_repo' &&
                ws.scope_id === scopeId &&
                (ws.branch ?? null) !== nextBranch
              ) {
                boundChanged = true
                return { ...ws, branch: nextBranch }
              }
              return ws
            })
            if (boundChanged) patch.boundWorkspaces = nextBound

            let sessionsChanged = false
            const nextSessions = s.sessions.map((sess) => {
              if (
                sess.workspace.kind === 'git_repo' &&
                sess.workspace.scope_id === scopeId &&
                (sess.workspace.branch ?? null) !== nextBranch
              ) {
                sessionsChanged = true
                return { ...sess, workspace: { ...sess.workspace, branch: nextBranch } }
              }
              return sess
            })
            if (sessionsChanged) patch.sessions = nextSessions

            let snapsChanged = false
            const nextSnaps: typeof s.snapshots = { ...s.snapshots }
            for (const [sid, snap] of Object.entries(s.snapshots)) {
              const ws = snap.summary.workspace
              if (
                ws.kind === 'git_repo' &&
                ws.scope_id === scopeId &&
                (ws.branch ?? null) !== nextBranch
              ) {
                snapsChanged = true
                nextSnaps[sid] = {
                  ...snap,
                  summary: {
                    ...snap.summary,
                    workspace: { ...ws, branch: nextBranch },
                  },
                }
              }
            }
            if (snapsChanged) patch.snapshots = nextSnaps
          }
          return patch
        })
        return res.status
      } catch (err) {
        if (isCurrentSeq(key, seq, client)) {
          const pe = normalizeProtocolError(err)
          const formatted = formatProtocolErrorMessage(pe)
          patchBucket(scopeId, (b) => ({
            ...b,
            gitStatusLoading: false,
            gitStatusError: pe.code === 'unsupported' || pe.code === 'user_cancelled' ? null : formatted,
          }))
          if (pe.code !== 'unsupported' && pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatted, code: pe.code })
          }
        }
        return null
      }
    },

    loadGitWorkingDiff: async (scopeId, relPath, staged) => {
      const client = get().client
      const diffKey = `${relPath}:${staged ? 'staged' : 'wt'}`
      const seqKey = `diff:${scopeId}:${diffKey}`
      const seq = nextSeq(seqKey)
      try {
        const res = await client.query({
          op: 'get_git_working_diff',
          workspace_scope_id: scopeId,
          rel_path: relPath,
          staged,
        })
        if (!isCurrentSeq(seqKey, seq, client) || res.op !== 'git_working_diff') return null
        patchBucket(scopeId, (b) => ({
          ...b,
          workingDiffByKey: { ...b.workingDiffByKey, [diffKey]: res.entry },
        }))
        set((s) => ({
          ideWorkingDiffByKey: { ...s.ideWorkingDiffByKey, [`${scopeId}:${diffKey}`]: res.entry },
        }) as Partial<T>)
        return res.entry
      } catch (err) {
        if (isCurrentSeq(seqKey, seq, client)) notifyErr(err)
        return null
      }
    },

    listGitBranches: async (scopeId, limit = null) => {
      const client = get().client
      const key = `branches:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, branchesLoading: true }))
      try {
        const res = await client.query({
          op: 'list_git_branches',
          workspace_scope_id: scopeId,
          limit,
        })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'git_branch_list') return []
        const branches = res.branches ?? []
        patchBucket(scopeId, (b) => ({ ...b, branches, branchesLoading: false }))
        return branches
      } catch {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, branchesLoading: false }))
        }
        return []
      }
    },

    loadGitCommitLog: async (scopeId, opts) => {
      const client = get().client
      const key = `log:${scopeId}`
      const seq = nextSeq(key)
      const append = Boolean(opts?.append)
      patchBucket(scopeId, (b) => ({ ...b, commitsLoading: true }))
      try {
        const res = await client.query({
          op: 'get_git_commit_log',
          workspace_scope_id: scopeId,
          cursor: opts?.cursor ?? null,
          limit: opts?.limit ?? 20,
        })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'git_commit_log') return []
        const incoming = res.commits ?? []
        patchBucket(scopeId, (b) => ({
          ...b,
          commits: append ? [...b.commits, ...incoming] : incoming,
          commitsNextCursor: res.next_cursor ?? null,
          commitsHasMore: Boolean(res.has_more),
          commitsLoading: false,
        }))
        return incoming
      } catch {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, commitsLoading: false }))
        }
        return []
      }
    },

    listGitStashes: async (scopeId) => {
      const client = get().client
      const key = `stashes:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, stashesLoading: true }))
      try {
        const res = await client.query({ op: 'list_git_stashes', workspace_scope_id: scopeId })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'git_stash_list') return []
        const stashes = res.stashes ?? []
        patchBucket(scopeId, (b) => ({ ...b, stashes, stashesLoading: false }))
        return stashes
      } catch {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, stashesLoading: false }))
        }
        return []
      }
    },

    stageGitPaths: async (scopeId, relPaths) => {
      if (relPaths.length === 0) return false
      return runScopedWrite(scopeId, 'stage', false, async () => {
        const client = get().client
        try {
          const res = await client.command({
            op: 'stage_git_paths',
            workspace_scope_id: scopeId,
            rel_paths: relPaths,
          })
          if (get().client !== client || res.op !== 'git_paths_staged') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            refreshLoadedWorkingDiffs(scopeId, relPaths),
          ])
          return true
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, 'stage', err)
          return false
        }
      })
    },

    unstageGitPaths: async (scopeId, relPaths) => {
      if (relPaths.length === 0) return false
      return runScopedWrite(scopeId, 'unstage', false, async () => {
        const client = get().client
        try {
          const res = await client.command({
            op: 'unstage_git_paths',
            workspace_scope_id: scopeId,
            rel_paths: relPaths,
          })
          if (get().client !== client || res.op !== 'git_paths_unstaged') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            refreshLoadedWorkingDiffs(scopeId, relPaths),
          ])
          return true
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, 'unstage', err)
          return false
        }
      })
    },

    applyGitHunkIndex: async (scopeId, relPath, hunkPatch, reverse, expectedFileSha256) =>
      runScopedWrite(scopeId, reverse ? 'unstage_hunk' : 'stage_hunk', false, async () => {
        const client = get().client
        try {
          const res = await client.command({
            op: 'apply_git_hunk_index',
            workspace_scope_id: scopeId,
            rel_path: relPath,
            hunk_patch: hunkPatch,
            reverse,
            expected_file_sha256: expectedFileSha256,
          })
          if (get().client !== client || res.op !== 'git_hunk_index_applied') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().loadGitWorkingDiff(scopeId, relPath, false),
            get().loadGitWorkingDiff(scopeId, relPath, true),
          ])
          return true
        } catch (err) {
          if (get().client === client) {
            const pe = notifyWriteErr(scopeId, reverse ? 'unstage_hunk' : 'stage_hunk', err)
            // B6: On CAS conflict, immediately refresh status & both diffs so stale SHA is replaced.
            if (pe.code === 'conflict') {
              await Promise.all([
                get().refreshGitWorkingStatus(scopeId),
                get().loadGitWorkingDiff(scopeId, relPath, false),
                get().loadGitWorkingDiff(scopeId, relPath, true),
              ])
            }
          }
          return false
        }
      }),

    discardGitWorkingPaths: async (scopeId, relPaths, includeUntracked) => {
      if (relPaths.length === 0) return false
      return runScopedWrite(scopeId, 'discard', false, async () => {
        const client = get().client
        let acquiredPrompt = false
        try {
          // R3-N2: Resolve native command inside try/catch and only acquire native prompt after it succeeds.
          const nativeCmd = requireNativeCommand(client, 'discard_git_working_paths')
          get().beginNativePrompt()
          acquiredPrompt = true
          // Destructive discard ALWAYS routes through native host approval receipt (`hex_native_command`).
          const res = await nativeCmd({
            op: 'discard_git_working_paths',
            workspace_scope_id: scopeId,
            rel_paths: relPaths,
            include_untracked: includeUntracked,
            host_approval_receipt_id: null,
          })
          if (get().client !== client || res.op !== 'git_working_paths_discarded') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            refreshLoadedWorkingDiffs(scopeId, relPaths),
          ])
          await get().reconcileIdeTabsForCheckout(scopeId, computeWorkspaceCheckoutSig(scopeId, get()), {
            reason: 'checkout_changed',
            force: true,
          })
          get().pushToast({ tone: 'ok', text: i18n.t('git.scDiscardedToast', { count: relPaths.length }) })
          return true
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, 'discard', err)
          return false
        } finally {
          if (acquiredPrompt) get().endNativePrompt()
        }
      })
    },

    createGitCommit: async (scopeId, message, amend = false, skipHooks = false) => {
      const trimmed = message.trim()
      if (!trimmed) return null
      return runScopedWrite(scopeId, 'commit', null, async () => {
        const client = get().client
        const cmdPayload = {
          op: 'create_git_commit' as const,
          workspace_scope_id: scopeId,
          message: trimmed,
          amend,
          skip_hooks: skipHooks,
          hook_approval_receipt_id: null,
        }
        const useNative = !skipHooks && Boolean(client.nativeCommand)
        if (useNative) get().beginNativePrompt()
        try {
          // When hooks are enabled, dispatch via native host channel so PushHookGate can mint hook approval receipt.
          const res = useNative
            ? await client.nativeCommand!(cmdPayload)
            : await client.command(cmdPayload)
          if (get().client !== client || res.op !== 'git_commit_created') return null
          patchBucket(scopeId, (b) => ({
            ...b,
            commitDraftMessage: '',
            commitAmend: false,
            commitDraftSuggestion: null,
          }))
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().loadGitCommitLog(scopeId),
            refreshLoadedWorkingDiffs(scopeId),
          ])
          get().pushToast({ tone: 'ok', text: i18n.t('git.scCommitCreatedToast', { sha: res.commit.short_oid }) })
          return res.commit
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, 'commit', err)
          return null
        } finally {
          if (useNative) get().endNativePrompt()
        }
      })
    },

    runGitStashOp: async (scopeId, op) =>
      runScopedWrite(scopeId, `stash:${op.kind}`, false, async () => {
        const client = get().client
        const isNativeDrop = op.kind === 'drop'
        let acquiredPrompt = false
        try {
          let res: CommandResponse
          if (isNativeDrop) {
            const nativeCmd = requireNativeCommand(client, 'run_git_stash_op')
            get().beginNativePrompt()
            acquiredPrompt = true
            res = await nativeCmd({
              op: 'run_git_stash_op',
              workspace_scope_id: scopeId,
              stash_op: { kind: 'drop', index: op.index, host_approval_receipt_id: null },
            })
          } else {
            res = await client.command({
              op: 'run_git_stash_op',
              workspace_scope_id: scopeId,
              stash_op: op,
            })
          }
          if (get().client !== client || res.op !== 'git_stash_op_completed') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().listGitStashes(scopeId),
            refreshLoadedWorkingDiffs(scopeId),
          ])
          await get().reconcileIdeTabsForCheckout(scopeId, computeWorkspaceCheckoutSig(scopeId, get()), {
            reason: 'checkout_changed',
            force: true,
          })
          get().pushToast({ tone: 'ok', text: i18n.t('git.scStashDoneToast') })
          return true
        } catch (err) {
          if (get().client === client) {
            const pe = normalizeProtocolError(err)
            const stashRefMatch =
              op.kind === 'push' && pe.code === 'conflict' && pe.details
                ? pe.details.match(/\bstash_ref=([^\s;]+)/)
                : null
            if (stashRefMatch) {
              const stashRef = stashRefMatch[1]
              const remMatch = pe.details?.match(/\buntracked_remaining=(\d+)/)
              const remaining = remMatch ? Number(remMatch[1]) : 0
              await Promise.all([
                get().refreshGitWorkingStatus(scopeId),
                get().listGitStashes(scopeId),
                refreshLoadedWorkingDiffs(scopeId),
              ])
              const partialMsg =
                remaining > 0
                  ? i18n.t('git.scStashPartialCleanupNotice', { stashRef, count: remaining })
                  : i18n.t('git.scStashPartialCleanupGeneric', { stashRef })
              patchBucket(scopeId, (b) => ({
                ...b,
                gitOpError: { op: 'stash:push', message: partialMsg, code: pe.code, surface: 'source_control' },
              }))
              get().pushToast({
                tone: 'info',
                text: partialMsg,
              })
            } else {
              notifyWriteErr(scopeId, `stash:${op.kind}`, err)
            }
          }
          return false
        } finally {
          if (acquiredPrompt) get().endNativePrompt()
        }
      }),

    runGitSyncOp: async (scopeId, op) =>
      runScopedWrite(scopeId, `sync:${op.kind}`, false, async () => {
        const client = get().client
        const isNativePush = op.kind === 'push'
        let acquiredPrompt = false
        try {
          let res: CommandResponse
          if (isNativePush) {
            const nativeCmd = requireNativeCommand(client, 'run_git_sync_op')
            get().beginNativePrompt()
            acquiredPrompt = true
            res = await nativeCmd({
              op: 'run_git_sync_op',
              workspace_scope_id: scopeId,
              sync_op: op,
              host_approval_receipt_id: null,
            })
          } else {
            res = await client.command({
              op: 'run_git_sync_op',
              workspace_scope_id: scopeId,
              sync_op: op,
              host_approval_receipt_id: null,
            })
          }
          if (get().client !== client || res.op !== 'git_sync_op_completed') return false
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().listGitBranches(scopeId),
            get().loadGitCommitLog(scopeId),
            refreshLoadedWorkingDiffs(scopeId),
          ])
          await get().reconcileIdeTabsForCheckout(scopeId, computeWorkspaceCheckoutSig(scopeId, get()), {
            reason: 'checkout_changed',
            force: op.kind === 'pull',
          })
          get().pushToast({ tone: 'ok', text: res.summary || i18n.t('git.scSyncDoneToast') })
          return true
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, `sync:${op.kind}`, err)
          return false
        } finally {
          if (acquiredPrompt) get().endNativePrompt()
        }
      }),

    draftGitCommitIntent: async (scopeId) => {
      const client = get().client
      const key = `draft:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, draftingCommitIntent: true }))
      try {
        const res = await client.command({
          op: 'draft_git_commit_intent',
          workspace_scope_id: scopeId,
        })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'git_commit_intent_drafted') return null
        const combined = res.draft.body ? `${res.draft.subject}\n\n${res.draft.body}` : res.draft.subject
        patchBucket(scopeId, (b) => ({
          ...b,
          commitDraftMessage: combined,
          commitDraftSuggestion: res.draft,
          draftingCommitIntent: false,
        }))
        return res.draft
      } catch (err) {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, draftingCommitIntent: false }))
          const pe = normalizeProtocolError(err)
          // Graceful degradation when AI draft backend is unavailable; never blocks deterministic commit.
          if (pe.code !== 'unsupported' && pe.code !== 'backend_unavailable') {
            notifyWriteErr(scopeId, 'draft_commit', err)
          }
        }
        return null
      }
    },

    switchGitBranch: async (sessionId, scopeId, branchName, stashDirty) =>
      runScopedWrite(scopeId, 'switch_branch', { ok: false }, async () => {
        const client = get().client
        patchBucket(scopeId, (b) => ({ ...b, branchSwitchNotice: null }))
        try {
          const res = await client.command({
            op: 'switch_git_branch',
            session_id: sessionId,
            workspace_scope_id: scopeId,
            branch_name: branchName,
            stash_dirty: stashDirty,
          })
          if (get().client !== client || res.op !== 'git_branch_switched') {
            return { ok: false }
          }
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().listGitBranches(scopeId),
            get().listGitStashes(scopeId),
            get().refreshWorktrees(scopeId),
            refreshLoadedWorkingDiffs(scopeId),
          ])
          await get().reconcileIdeTabsForCheckout(scopeId, computeWorkspaceCheckoutSig(scopeId, get()), {
            reason: 'branch_changed',
            force: true,
            sessionId,
          })
          get().pushToast({
            tone: 'ok',
            text: res.result.stash_ref
              ? i18n.t('git.branchSwitchedWithStashToast', {
                  branch: res.result.branch_name,
                  stashRef: res.result.stash_ref,
                })
              : i18n.t('git.branchSwitchedToast', { branch: res.result.branch_name }),
          })
          return { ok: true, result: res.result, stashRef: res.result.stash_ref ?? null }
        } catch (err) {
          if (get().client !== client) return { ok: false }
          const pe = normalizeProtocolError(err)
          if (pe.code === 'user_cancelled') return { ok: false }
          const stashRef = stashDirty ? extractStashRef(pe.details, pe.message) : null
          if (stashDirty && stashRef) {
            const keptMsg = i18n.t('git.branchSwitchFailedStashKept', { stashRef })
            patchBucket(scopeId, (b) => ({
              ...b,
              branchSwitchNotice: {
                kind: 'stash_kept',
                message: keptMsg,
                stashRef,
              },
              gitOpError: { op: 'switch_branch', message: keptMsg, code: pe.code },
            }))
            void get().listGitStashes(scopeId)
            return { ok: false, stashRef, errorMessage: pe.message }
          }
          if (isBranchAlreadyInWorktreeError(pe)) {
            const msg = formatBranchSwitchError(pe, branchName)
            patchBucket(scopeId, (b) => ({
              ...b,
              branchSwitchNotice: { kind: 'conflict', message: msg },
              gitOpError: { op: 'switch_branch', message: msg, code: pe.code },
            }))
            get().pushToast({ tone: 'err', text: msg, code: pe.code })
            return { ok: false, conflict: true, errorMessage: msg }
          }
          if (pe.code === 'conflict') {
            const msg = stashDirty ? formatBranchSwitchError(pe, branchName) : i18n.t('git.branchSwitchConflictAborted')
            patchBucket(scopeId, (b) => ({
              ...b,
              branchSwitchNotice: { kind: 'conflict', message: msg },
              gitOpError: { op: 'switch_branch', message: msg, code: pe.code },
            }))
            return { ok: false, conflict: true, errorMessage: msg }
          }
          const localizedMessage = formatBranchSwitchError(pe, branchName)
          patchBucket(scopeId, (b) => ({
            ...b,
            branchSwitchNotice: { kind: 'error', message: localizedMessage },
            gitOpError: { op: 'switch_branch', message: localizedMessage, code: pe.code, surface: 'source_control' },
          }))
          get().pushToast({ tone: 'err', text: localizedMessage, code: pe.code })
          return { ok: false, errorMessage: localizedMessage }
        }
      }),

    createGitBranch: async (sessionId, scopeId, branchName, startPoint = null, checkout = true) =>
      runScopedWrite(scopeId, 'create_branch', null, async () => {
        const client = get().client
        try {
          const res = await client.command({
            op: 'create_git_branch',
            session_id: sessionId,
            workspace_scope_id: scopeId,
            branch_name: branchName,
            start_point: startPoint,
            checkout,
          })
          if (get().client !== client || res.op !== 'git_branch_created') return null
          await Promise.all([
            get().refreshGitWorkingStatus(scopeId),
            get().listGitBranches(scopeId),
            refreshLoadedWorkingDiffs(scopeId),
          ])
          if (checkout) {
            await get().reconcileIdeTabsForCheckout(scopeId, computeWorkspaceCheckoutSig(scopeId, get()), {
              reason: 'branch_changed',
              force: true,
              sessionId,
            })
          }
          get().pushToast({ tone: 'ok', text: i18n.t('git.branchCreatedToast', { branch: res.branch.name }) })
          return res.branch
        } catch (err) {
          if (get().client === client) notifyWriteErr(scopeId, 'create_branch', err)
          return null
        }
      }),

    setGitCommitDraftMessage: (scopeId, message) => {
      patchBucket(scopeId, (b) => ({ ...b, commitDraftMessage: message }))
    },

    setGitCommitAmend: (scopeId, amend) => {
      patchBucket(scopeId, (b) => ({ ...b, commitAmend: amend }))
    },

    clearBranchSwitchNotice: (scopeId) => {
      patchBucket(scopeId, (b) => ({ ...b, branchSwitchNotice: null }))
    },

    setGitOpError: (scopeId, error) => {
      patchBucket(scopeId, (b) => ({ ...b, gitOpError: error }))
    },

    clearGitOpError: (scopeId) => {
      patchBucket(scopeId, (b) => ({ ...b, gitOpError: null, gitStatusError: null, branchSwitchNotice: null }))
    },

    quickOpenFiles: async (scopeId, query, activeSessionId = null, limit = 40) => {
      const client = get().client
      const key = `quickopen:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, quickOpenQuery: query, quickOpenLoading: true }))
      try {
        const res = await client.query({
          op: 'quick_open_files',
          workspace_scope_id: scopeId,
          query,
          limit,
          active_session_id: activeSessionId,
        })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'quick_open_file_list') return []
        const hits = res.hits ?? []
        patchBucket(scopeId, (b) => ({
          ...b,
          quickOpenHits: hits,
          quickOpenIndexedFiles: res.indexed_files ?? hits.length,
          quickOpenLoading: false,
        }))
        return hits
      } catch {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, quickOpenLoading: false }))
        }
        return []
      }
    },

    searchWorkspaceCode: async (scopeId, opts) => {
      const client = get().client
      const key = `codesearch:${scopeId}`
      const seq = nextSeq(key)
      const isRegex = Boolean(opts.isRegex)
      const caseSensitive = Boolean(opts.caseSensitive)
      const includeGlob = opts.includeGlob ?? ''
      const excludeGlob = opts.excludeGlob ?? ''

      if (!opts.query.trim()) {
        patchBucket(scopeId, (b) => ({
          ...b,
          codeSearchQuery: opts.query,
          codeSearchIsRegex: isRegex,
          codeSearchCaseSensitive: caseSensitive,
          codeSearchIncludeGlob: includeGlob,
          codeSearchExcludeGlob: excludeGlob,
          codeSearchMatches: [],
          codeSearchTruncated: false,
          codeSearchElapsedMs: null,
          codeSearchLoading: false,
          codeSearchError: null,
        }))
        return []
      }

      if (isRegex) {
        const safety = validateSafeFindRegex(opts.query)
        if (!safety.ok) {
          const errKey =
            safety.reason === 'too_long'
              ? 'ide.findRegexTooLong'
              : safety.reason === 'invalid_syntax'
                ? 'ide.findRegexInvalid'
                : 'ide.findRegexUnsafe'
          patchBucket(scopeId, (b) => ({
            ...b,
            codeSearchQuery: opts.query,
            codeSearchIsRegex: isRegex,
            codeSearchCaseSensitive: caseSensitive,
            codeSearchIncludeGlob: includeGlob,
            codeSearchExcludeGlob: excludeGlob,
            codeSearchMatches: [],
            codeSearchTruncated: false,
            codeSearchLoading: false,
            codeSearchError: i18n.t(errKey),
          }))
          return []
        }
      }

      patchBucket(scopeId, (b) => ({
        ...b,
        codeSearchQuery: opts.query,
        codeSearchIsRegex: isRegex,
        codeSearchCaseSensitive: caseSensitive,
        codeSearchIncludeGlob: includeGlob,
        codeSearchExcludeGlob: excludeGlob,
        codeSearchLoading: true,
        codeSearchError: null,
      }))

      try {
        const res = await client.query({
          op: 'search_workspace_code',
          workspace_scope_id: scopeId,
          query: opts.query,
          is_regex: isRegex,
          case_sensitive: caseSensitive,
          include_glob: includeGlob.trim() || null,
          exclude_glob: excludeGlob.trim() || null,
          max_matches: opts.maxMatches ?? null,
        })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'workspace_code_search_results') return []
        const matches = res.matches ?? []
        patchBucket(scopeId, (b) => ({
          ...b,
          codeSearchMatches: matches,
          codeSearchTruncated: Boolean(res.truncated),
          codeSearchElapsedMs: res.elapsed_ms ?? null,
          codeSearchLoading: false,
          codeSearchError: null,
        }))
        return matches
      } catch (err) {
        if (isCurrentSeq(key, seq, client)) {
          const pe = normalizeProtocolError(err)
          patchBucket(scopeId, (b) => ({
            ...b,
            codeSearchLoading: false,
            codeSearchError: pe.message,
          }))
        }
        return []
      }
    },

    refreshWorkspaceDiagnostics: async (scopeId) => {
      const client = get().client
      const key = `diag:${scopeId}`
      const seq = nextSeq(key)
      patchBucket(scopeId, (b) => ({ ...b, diagnosticsLoading: true }))
      try {
        const res = await client.query({ op: 'get_workspace_diagnostics', workspace_scope_id: scopeId })
        if (!isCurrentSeq(key, seq, client) || res.op !== 'workspace_diagnostics') return null
        patchBucket(scopeId, (b) => ({
          ...b,
          diagnostics: res.snapshot,
          diagnosticsLoading: false,
        }))
        return res.snapshot
      } catch {
        if (isCurrentSeq(key, seq, client)) {
          patchBucket(scopeId, (b) => ({ ...b, diagnosticsLoading: false }))
        }
        return null
      }
    },

    subscribeWorkspaceDiagnostics: async (scopeId) => {
      if (diagSubScopeId === scopeId && diagSubHandle) return
      await cleanupDiagSub()
      const client = get().client
      const token = ++diagSubToken
      diagSubScopeId = scopeId
      try {
        const handle = await client.subscribe(
          { kind: 'workspace_diagnostics', workspace_scope_id: scopeId },
          {
            onEvent: (payload) => {
              if (token !== diagSubToken || get().client !== client) return
              if (payload.channel !== 'workspace_diagnostics') return
              if (payload.snapshot.workspace_scope_id !== scopeId) return
              patchBucket(scopeId, (b) => ({
                ...b,
                diagnostics: payload.snapshot,
                diagnosticsLoading: false,
              }))
            },
          },
        )
        if (token !== diagSubToken || get().client !== client) {
          await handle.unsubscribe().catch(() => {})
          return
        }
        diagSubHandle = handle
      } catch {
        // Subscription optional when daemon diagnostic stream is unavailable; pull query still works.
        if (token === diagSubToken) {
          diagSubScopeId = null
        }
      }
    },

    unsubscribeWorkspaceDiagnostics: async () => {
      await cleanupDiagSub()
    },

    openFileAtLocation: async (sessionId, scopeId, relPath, line, col) => {
      const client = get().client
      const safeLine = Math.max(1, Math.trunc(line))
      const safeCol = col !== undefined && Number.isFinite(col) ? Math.max(1, Math.trunc(col)) : undefined
      // B2: Exit Diff mode before opening so the jump always lands visibly in the code editor.
      get().setIdeDiffMode(false)
      const cur = get()
      const curSessionWs =
        (cur.activeSessionId ? cur.snapshots[cur.activeSessionId]?.summary.workspace : undefined) ??
        cur.sessions.find((s) => s.session_id === sessionId)?.workspace
      const inferredScopeId =
        cur.ideActiveScopeId ??
        (curSessionWs && curSessionWs.kind !== 'unbound' ? curSessionWs.scope_id : null)
      const alreadyLoadedActive =
        inferredScopeId === scopeId &&
        cur.ideActivePath === relPath &&
        cur.ideLoadingPath !== relPath &&
        Object.prototype.hasOwnProperty.call(cur.ideContentByPath, relPath) &&
        !cur.ideFileErrorByPath[relPath] &&
        cur.ideCheckoutWarningByPath[relPath]?.missingInCheckout !== true
      if (!alreadyLoadedActive) {
        const ok = await cur.openWorkspaceFile(sessionId, scopeId, relPath)
        if (!ok || get().client !== client) return false
      }
      set((s) => {
        const nonce = nextJumpNonce(s.ideJumpTarget?.nonce, s.ideJumpColTarget?.nonce)
        return {
          ideJumpTarget: { path: relPath, line: safeLine, nonce },
          ideJumpColTarget:
            safeCol !== undefined ? { path: relPath, line: safeLine, col: safeCol, nonce } : null,
        } as Partial<T>
      })
      return true
    },

    resetGitSearchState: () => {
      reqSeq.clear()
      busyScopes.clear()
      void cleanupDiagSub()
      set({ gitSearchByScope: {}, ideJumpColTarget: null } as Partial<T>)
    },
  }
}
