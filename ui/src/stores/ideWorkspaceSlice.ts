// V38-UI-IDE-CM6: Scope-bucketed IDE Workspace State (`INV-V38-IDE-03`) + Tree CRUD / Trash / Diff / Drop actions.
// Keeps `ui/src/store.ts` net delta <= +25 L while isolating open tabs, active path, drafts,
// SHAs, expanded directories, and diff mode strictly per `WorkspaceScopeId`.
import {
  MAX_CHUNKED_FILE_BYTES,
  type CommitDroppedImportRequest,
  type CommitDroppedImportResult,
  type DiffFileEntry,
  type GitWorkingStatus,
  type SessionId,
  type SessionSummary,
  type CanonicalSessionSnapshot,
  type Sha256Hex,
  type TrashInspectResult,
  type WorkspaceEntryKind,
  type WorkspaceScope,
  type WorkspaceScopeId,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, readWorkspaceFileChunked, type HexClient } from '@/transport/client'
import { upsertRecordWithLru } from './streamDeltaCoalescer'
import type { WorkbenchIdeExtensions } from './workbenchSlice'
import type { W3Slice, W3SliceHost } from './w3Types'

export const MAX_IDE_SCOPE_BUCKETS = 3 as const
const RECONCILE_SINGLE_FRAME_MAX_BYTES = 48 * 1024
const utf8Encoder = new TextEncoder()

export interface IdeCheckoutWarning {
  reason: 'worktree_changed' | 'branch_changed' | 'missing_in_checkout'
  missingInCheckout: boolean
  branch?: string | null
}

export interface ReconcileIdeCheckoutOptions {
  reason?: 'worktree_changed' | 'branch_changed' | 'checkout_changed'
  force?: boolean
  sessionId?: SessionId | null
}

export interface IdeScopeBucket {
  ideOpenTabs: string[]
  ideActivePath: string | null
  ideContentByPath: Record<string, string>
  ideDraftsByPath: Record<string, string>
  ideShaByPath: Record<string, string>
  ideByteLengthByPath: Record<string, number>
  ideConflictByPath: Record<string, string | null>
  ideCandidateBackupByPath: Record<string, string | null>
  ideFileErrorByPath: Record<string, string | null>
  ideTruncatedByPath: Record<string, boolean>
  ideCheckoutWarningByPath?: Record<string, IdeCheckoutWarning | null>
  ideCheckoutSig?: string | null
  ideExpandedDirs: Record<string, boolean>
  ideDiffMode: boolean
}

export interface IdeWorkspaceSlice {
  ideActiveScopeId: WorkspaceScopeId | null
  ideBucketsByScope: Record<string, IdeScopeBucket>
  ideCheckoutSigByScope: Record<string, string | null>
  ideCheckoutWarningByPath: Record<string, IdeCheckoutWarning | null>
  ideExpandedDirs: Record<string, boolean>
  ideDiffMode: boolean
  ideTreeCollapsed: boolean
  ideSidebarTab: 'files' | 'search'
  ideTreeFocusNonce: number
  ideConsumedTreeFocusNonce: number
  ideSearchFocusNonce: number
  ideQuickOpenNonce: number
  ideConsumedQuickOpenNonce: number
  ideGitStatusByScope: Record<string, GitWorkingStatus | null>
  ideWorkingDiffByKey: Record<string, DiffFileEntry | null>

  syncIdeWorkspaceScope: (nextScopeId: WorkspaceScopeId | null) => void
  reconcileIdeTabsForCheckout: (
    scopeId: WorkspaceScopeId,
    nextSig: string | null,
    opts?: ReconcileIdeCheckoutOptions,
  ) => Promise<void>
  clearIdeCheckoutWarning: (relPath: string) => void
  onLinkedWorktreeBound: (scopeId: WorkspaceScopeId) => Promise<void>
  resetIdeWorkspaceScopeState: (nextScopeId: WorkspaceScopeId | null) => void
  clearIdeScopeBucket: (scopeId: WorkspaceScopeId) => void
  setIdeExpandedDirs: (
    next: Record<string, boolean> | ((prev: Record<string, boolean>) => Record<string, boolean>),
  ) => void
  expandIdeDirForScope: (scopeId: WorkspaceScopeId, relDir: string) => string[]
  toggleIdeExpandedDir: (relDir: string) => boolean
  collapseAllIdeDirs: () => void
  setIdeDiffMode: (open: boolean) => void
  setIdeTreeCollapsed: (collapsed: boolean) => void
  setIdeSidebarTab: (tab: 'files' | 'search') => void
  markIdeTreeFocusConsumed: (nonce: number) => void
  toggleIdeFileTree: () => void
  requestIdeWorkspaceSearch: () => void
  requestIdeQuickOpen: () => void
  markIdeQuickOpenConsumed: (nonce: number) => void
  loadIdeGitStatus: (scopeId: WorkspaceScopeId) => Promise<GitWorkingStatus | null>
  loadIdeWorkingDiff: (
    scopeId: WorkspaceScopeId,
    relPath: string,
    staged?: boolean,
  ) => Promise<DiffFileEntry | null>
  createWorkspaceEntry: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relPath: string,
    kind: WorkspaceEntryKind,
  ) => Promise<boolean>
  renameWorkspaceEntry: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    fromRelPath: string,
    toRelPath: string,
  ) => Promise<boolean>
  inspectWorkspaceEntryForTrash: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relPath: string,
  ) => Promise<TrashInspectResult | null>
  trashWorkspaceEntry: (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relPath: string,
  ) => Promise<boolean>
  commitDroppedImport: (
    req: CommitDroppedImportRequest,
    targetRelDir?: string,
  ) => Promise<CommitDroppedImportResult | null>
}

export type IdeWorkspaceSliceHost = W3Slice &
  W3SliceHost &
  WorkbenchIdeExtensions &
  IdeWorkspaceSlice & {
    client: HexClient
    activeSessionId: SessionId | null
    sessions: SessionSummary[]
    snapshots: Record<string, CanonicalSessionSnapshot>
    worktreesByScope?: Record<WorkspaceScopeId, WorktreeSummary[]>
    ideJumpColTarget?: { path: string; line: number; col?: number; nonce: number } | null
    refreshGitWorkingStatus?: (scopeId: WorkspaceScopeId) => Promise<GitWorkingStatus | null>
    focusMode?: boolean
  }

export function parseWorktreeIdFromCheckoutSig(sig: string | null | undefined): string {
  if (!sig) return ''
  const idx = sig.indexOf('|')
  return idx === -1 ? sig : sig.slice(0, idx)
}

export function parseBranchFromCheckoutSig(sig: string | null | undefined): string {
  if (!sig) return ''
  const first = sig.indexOf('|')
  if (first === -1) return ''
  const second = sig.indexOf('|', first + 1)
  return second === -1 ? sig.slice(first + 1) : sig.slice(first + 1, second)
}

function parseHeadOidFromCheckoutSig(sig: string | null | undefined): string {
  if (!sig) return ''
  const first = sig.indexOf('|')
  if (first === -1) return ''
  const second = sig.indexOf('|', first + 1)
  return second === -1 ? '' : sig.slice(second + 1)
}

/**
 * 0-protocol checkout signature: `${worktrees[0].worktree_id}|${branch}|${headOid}`.
 * Relies on `worktrees.rs:199` sorting the active root at `worktrees[0]`.
 */
export function computeWorkspaceCheckoutSig(
  scopeId: WorkspaceScopeId,
  state: {
    worktreesByScope?: Record<string, WorktreeSummary[]>
    ideGitStatusByScope?: Record<string, GitWorkingStatus | null>
    boundWorkspaces?: ReadonlyArray<WorkspaceScope>
    workspace?: WorkspaceScope | null
  },
): string | null {
  const activeWt = state.worktreesByScope?.[scopeId]?.[0] ?? null
  const gitStatus = state.ideGitStatusByScope?.[scopeId] ?? null
  const boundWs =
    state.workspace && state.workspace.kind !== 'unbound' && state.workspace.scope_id === scopeId
      ? state.workspace
      : state.boundWorkspaces?.find((w) => w.kind !== 'unbound' && w.scope_id === scopeId) ?? null
  const worktreeId = activeWt?.worktree_id ?? ''
  const branch =
    gitStatus?.branch ??
    activeWt?.branch_name ??
    (boundWs && boundWs.kind === 'git_repo' ? boundWs.branch ?? '' : '')
  const headOid = gitStatus?.head_oid ?? activeWt?.head_oid ?? ''
  if (!worktreeId && !branch && !headOid) return null
  return `${worktreeId}|${branch}|${headOid}`
}

export function detectRecognizedLinkedWorktree(
  prevWorktrees: readonly WorktreeSummary[],
  nextWorktrees: readonly WorktreeSummary[],
): { recognized: boolean; activeBranch: string | null } {
  const prevCount = prevWorktrees.length
  const nextCount = nextWorktrees.length
  const prevActiveId = prevWorktrees[0]?.worktree_id ?? null
  const nextActiveId = nextWorktrees[0]?.worktree_id ?? null
  const recognized =
    nextCount > 0 &&
    ((prevCount > 0 && (nextCount !== prevCount || (nextActiveId !== null && nextActiveId !== prevActiveId))) ||
      (prevCount === 0 && nextCount > 1))
  return {
    recognized,
    activeBranch: nextWorktrees[0]?.branch_name ?? null,
  }
}

export async function onLinkedWorktreeBound(
  hostOrGetter:
    | (() => Pick<
        IdeWorkspaceSliceHost,
        | 'boundWorkspaces'
        | 'worktreesByScope'
        | 'ideGitStatusByScope'
        | 'refreshWorktrees'
        | 'loadIdeGitStatus'
        | 'refreshGitWorkingStatus'
        | 'reconcileIdeTabsForCheckout'
      >)
    | Pick<
        IdeWorkspaceSliceHost,
        | 'boundWorkspaces'
        | 'worktreesByScope'
        | 'ideGitStatusByScope'
        | 'refreshWorktrees'
        | 'loadIdeGitStatus'
        | 'refreshGitWorkingStatus'
        | 'reconcileIdeTabsForCheckout'
      >,
  scopeId: WorkspaceScopeId,
): Promise<void> {
  const readHost = () => (typeof hostOrGetter === 'function' ? hostOrGetter() : hostOrGetter)
  const initial = readHost()
  const ws = initial.boundWorkspaces.find((w) => w.scope_id === scopeId)
  const isGit = ws ? ws.kind === 'git_repo' : true
  if (isGit) {
    await Promise.allSettled([
      initial.refreshWorktrees(scopeId),
      initial.refreshGitWorkingStatus
        ? initial.refreshGitWorkingStatus(scopeId)
        : initial.loadIdeGitStatus(scopeId),
    ])
  }
  const latest = readHost()
  const nextSig = computeWorkspaceCheckoutSig(scopeId, latest)
  if (nextSig) {
    await latest.reconcileIdeTabsForCheckout(scopeId, nextSig, { reason: 'worktree_changed' })
  }
}

const isVirtualPath = (p: string): boolean => p.startsWith('attached/')

export const IDE_TREE_COLLAPSED_KEY = 'hexagon.ide.treeCollapsed'

export function readExplicitStoredIdeTreeCollapsed(): boolean | null {
  try {
    if (typeof localStorage === 'undefined') return null
    const raw = localStorage.getItem(IDE_TREE_COLLAPSED_KEY)
    if (raw === 'true') return true
    if (raw === 'false') return false
    return null
  } catch {
    return null
  }
}

function readStoredIdeTreeCollapsed(fallback = false): boolean {
  return readExplicitStoredIdeTreeCollapsed() ?? fallback
}

function writeStoredIdeTreeCollapsed(collapsed: boolean): void {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(IDE_TREE_COLLAPSED_KEY, String(collapsed))
    }
  } catch {
    // Ignore storage quota or private-mode access errors.
  }
}

function emptyBucket(): IdeScopeBucket {
  return {
    ideOpenTabs: [],
    ideActivePath: null,
    ideContentByPath: {},
    ideDraftsByPath: {},
    ideShaByPath: {},
    ideByteLengthByPath: {},
    ideConflictByPath: {},
    ideCandidateBackupByPath: {},
    ideFileErrorByPath: {},
    ideTruncatedByPath: {},
    ideCheckoutWarningByPath: {},
    ideCheckoutSig: null,
    ideExpandedDirs: {},
    ideDiffMode: false,
  }
}

function splitRecord<V>(rec: Record<string, V>): { virtual: Record<string, V>; scoped: Record<string, V> } {
  const virtual: Record<string, V> = {}
  const scoped: Record<string, V> = {}
  for (const [k, v] of Object.entries(rec)) {
    if (isVirtualPath(k)) virtual[k] = v
    else scoped[k] = v
  }
  return { virtual, scoped }
}

function renamePathInRecord<V>(rec: Record<string, V>, fromPath: string, toPath: string): Record<string, V> {
  const fromPrefix = `${fromPath}/`
  const out: Record<string, V> = {}
  for (const [k, v] of Object.entries(rec)) {
    if (k === fromPath) out[toPath] = v
    else if (k.startsWith(fromPrefix)) out[`${toPath}/${k.slice(fromPrefix.length)}`] = v
    else out[k] = v
  }
  return out
}

function removePathFromRecord<V>(rec: Record<string, V>, targetPath: string): Record<string, V> {
  const prefix = `${targetPath}/`
  const out: Record<string, V> = {}
  for (const [k, v] of Object.entries(rec)) {
    if (k !== targetPath && !k.startsWith(prefix)) out[k] = v
  }
  return out
}

function parentDirOf(relPath: string): string | null {
  const idx = relPath.lastIndexOf('/')
  return idx === -1 ? null : relPath.slice(0, idx)
}

export function ancestorDirPrefixes(relDir: string): string[] {
  const cleaned = relDir.trim().replace(/^\/+|\/+$/g, '')
  if (!cleaned) return []
  const parts = cleaned.split('/').filter(Boolean)
  const out: string[] = []
  let acc = ''
  for (const part of parts) {
    acc = acc ? `${acc}/${part}` : part
    out.push(acc)
  }
  return out
}

function pruneWorkspaceFilesSubtree<V>(
  filesByKey: Record<string, V>,
  scopeId: WorkspaceScopeId,
  relPath: string,
): Record<string, V> {
  const exactKey = `${scopeId}:${relPath}`
  const subtreePrefix = `${scopeId}:${relPath}/`
  const out: Record<string, V> = {}
  for (const [k, v] of Object.entries(filesByKey)) {
    if (k !== exactKey && !k.startsWith(subtreePrefix)) out[k] = v
  }
  return out
}

function applyRenameToBucket(bucket: IdeScopeBucket, fromRelPath: string, toRelPath: string): IdeScopeBucket {
  const fromPrefix = `${fromRelPath}/`
  const remapPath = (p: string) =>
    p === fromRelPath ? toRelPath : p.startsWith(fromPrefix) ? `${toRelPath}/${p.slice(fromPrefix.length)}` : p
  return {
    ...bucket,
    ideOpenTabs: bucket.ideOpenTabs.map(remapPath),
    ideActivePath: bucket.ideActivePath ? remapPath(bucket.ideActivePath) : null,
    ideContentByPath: renamePathInRecord(bucket.ideContentByPath, fromRelPath, toRelPath),
    ideDraftsByPath: renamePathInRecord(bucket.ideDraftsByPath, fromRelPath, toRelPath),
    ideShaByPath: renamePathInRecord(bucket.ideShaByPath, fromRelPath, toRelPath),
    ideByteLengthByPath: renamePathInRecord(bucket.ideByteLengthByPath, fromRelPath, toRelPath),
    ideConflictByPath: renamePathInRecord(bucket.ideConflictByPath, fromRelPath, toRelPath),
    ideCandidateBackupByPath: renamePathInRecord(bucket.ideCandidateBackupByPath, fromRelPath, toRelPath),
    ideFileErrorByPath: renamePathInRecord(bucket.ideFileErrorByPath, fromRelPath, toRelPath),
    ideTruncatedByPath: renamePathInRecord(bucket.ideTruncatedByPath, fromRelPath, toRelPath),
    ideCheckoutWarningByPath: renamePathInRecord(bucket.ideCheckoutWarningByPath ?? {}, fromRelPath, toRelPath),
    ideExpandedDirs: renamePathInRecord(bucket.ideExpandedDirs, fromRelPath, toRelPath),
  }
}

function applyTrashToBucket(bucket: IdeScopeBucket, relPath: string): IdeScopeBucket {
  const prefix = `${relPath}/`
  const nextTabs = bucket.ideOpenTabs.filter((p) => p !== relPath && !p.startsWith(prefix))
  const activeInvalidated =
    bucket.ideActivePath !== null && (bucket.ideActivePath === relPath || bucket.ideActivePath.startsWith(prefix))
  return {
    ...bucket,
    ideOpenTabs: nextTabs,
    ideActivePath: activeInvalidated ? (nextTabs[nextTabs.length - 1] ?? null) : bucket.ideActivePath,
    ideContentByPath: removePathFromRecord(bucket.ideContentByPath, relPath),
    ideDraftsByPath: removePathFromRecord(bucket.ideDraftsByPath, relPath),
    ideShaByPath: removePathFromRecord(bucket.ideShaByPath, relPath),
    ideByteLengthByPath: removePathFromRecord(bucket.ideByteLengthByPath, relPath),
    ideConflictByPath: removePathFromRecord(bucket.ideConflictByPath, relPath),
    ideCandidateBackupByPath: removePathFromRecord(bucket.ideCandidateBackupByPath, relPath),
    ideFileErrorByPath: removePathFromRecord(bucket.ideFileErrorByPath, relPath),
    ideTruncatedByPath: removePathFromRecord(bucket.ideTruncatedByPath, relPath),
    ideCheckoutWarningByPath: removePathFromRecord(bucket.ideCheckoutWarningByPath ?? {}, relPath),
    ideExpandedDirs: removePathFromRecord(bucket.ideExpandedDirs, relPath),
  }
}

interface IdeTabContainer {
  ideOpenTabs: string[]
  ideActivePath: string | null
  ideContentByPath: Record<string, string>
  ideDraftsByPath: Record<string, string>
  ideShaByPath: Record<string, string>
  ideByteLengthByPath: Record<string, number>
  ideConflictByPath: Record<string, string | null>
  ideCandidateBackupByPath: Record<string, string | null>
  ideFileErrorByPath: Record<string, string | null>
  ideTruncatedByPath: Record<string, boolean>
  ideCheckoutWarningByPath: Record<string, IdeCheckoutWarning | null>
}

type CheckoutProbeResult =
  | {
      relPath: string
      status: 'exists'
      contentUtf8: string
      sha256: Sha256Hex
      byteLength: number
      truncated: boolean
    }
  | { relPath: string; status: 'missing' }
  | { relPath: string; status: 'error' }

function failCloseDirtyTabsForWorktreeChange(
  container: IdeTabContainer,
  branch: string | null,
): Pick<IdeTabContainer, 'ideShaByPath' | 'ideCandidateBackupByPath' | 'ideCheckoutWarningByPath'> {
  const nextSha = { ...container.ideShaByPath }
  const nextBackup = { ...container.ideCandidateBackupByPath }
  const nextWarnings = { ...container.ideCheckoutWarningByPath }
  for (const relPath of container.ideOpenTabs) {
    if (isVirtualPath(relPath)) continue
    const draft = container.ideDraftsByPath[relPath]
    const isDirty = draft !== undefined && draft !== container.ideContentByPath[relPath]
    if (!isDirty) continue
    delete nextSha[relPath]
    nextBackup[relPath] = draft
    nextWarnings[relPath] = { reason: 'worktree_changed', missingInCheckout: false, branch }
  }
  return {
    ideShaByPath: nextSha,
    ideCandidateBackupByPath: nextBackup,
    ideCheckoutWarningByPath: nextWarnings,
  }
}

function applyCheckoutProbeResults(
  container: IdeTabContainer,
  results: readonly CheckoutProbeResult[],
  opts: {
    prevShaByPath: Record<string, string>
    worktreeChanged: boolean
    nextBranch: string | null
  },
): IdeTabContainer {
  let nextTabs = [...container.ideOpenTabs]
  let nextActive = container.ideActivePath
  const nextContent = { ...container.ideContentByPath }
  const nextDrafts = { ...container.ideDraftsByPath }
  const nextSha = { ...container.ideShaByPath }
  const nextByteLen = { ...container.ideByteLengthByPath }
  const nextConflict = { ...container.ideConflictByPath }
  const nextBackup = { ...container.ideCandidateBackupByPath }
  const nextErr = { ...container.ideFileErrorByPath }
  const nextTrunc = { ...container.ideTruncatedByPath }
  const nextWarnings = { ...container.ideCheckoutWarningByPath }

  for (const item of results) {
    const { relPath } = item
    if (!nextTabs.includes(relPath) || isVirtualPath(relPath)) continue
    const draft = nextDrafts[relPath]
    const isDirty = draft !== undefined && draft !== nextContent[relPath]

    if (item.status === 'missing') {
      if (!isDirty) {
        nextTabs = nextTabs.filter((p) => p !== relPath)
        if (nextActive === relPath) nextActive = nextTabs[nextTabs.length - 1] ?? null
        delete nextContent[relPath]
        delete nextDrafts[relPath]
        delete nextSha[relPath]
        delete nextByteLen[relPath]
        delete nextConflict[relPath]
        delete nextBackup[relPath]
        delete nextErr[relPath]
        delete nextTrunc[relPath]
        delete nextWarnings[relPath]
      } else {
        delete nextSha[relPath]
        nextBackup[relPath] = draft
        nextWarnings[relPath] = {
          reason: opts.worktreeChanged ? 'worktree_changed' : 'missing_in_checkout',
          missingInCheckout: true,
          branch: opts.nextBranch,
        }
      }
      continue
    }

    if (item.status === 'exists') {
      const prevSha = opts.prevShaByPath[relPath]
      if (!isDirty) {
        if (
          prevSha !== item.sha256 ||
          nextSha[relPath] !== item.sha256 ||
          nextContent[relPath] !== item.contentUtf8
        ) {
          nextContent[relPath] = item.contentUtf8
          nextSha[relPath] = item.sha256
          nextByteLen[relPath] = item.byteLength
          nextTrunc[relPath] = item.truncated
          nextConflict[relPath] = null
          nextErr[relPath] = null
        }
        nextWarnings[relPath] = null
      } else if (opts.worktreeChanged) {
        // CRITICAL (Scenario 4): Never restore SHA on dirty tabs across a worktree change even if SHA matches!
        delete nextSha[relPath]
        nextBackup[relPath] = draft
        nextWarnings[relPath] = {
          reason: 'worktree_changed',
          missingInCheckout: false,
          branch: opts.nextBranch,
        }
      } else if (prevSha && item.sha256 !== prevSha) {
        delete nextSha[relPath]
        nextBackup[relPath] = draft
        nextWarnings[relPath] = {
          reason: 'branch_changed',
          missingInCheckout: false,
          branch: opts.nextBranch,
        }
      } else {
        nextWarnings[relPath] = null
      }
    }
  }

  return {
    ideOpenTabs: nextTabs,
    ideActivePath: nextActive,
    ideContentByPath: nextContent,
    ideDraftsByPath: nextDrafts,
    ideShaByPath: nextSha,
    ideByteLengthByPath: nextByteLen,
    ideConflictByPath: nextConflict,
    ideCandidateBackupByPath: nextBackup,
    ideFileErrorByPath: nextErr,
    ideTruncatedByPath: nextTrunc,
    ideCheckoutWarningByPath: nextWarnings,
  }
}

export function resolveActiveWorkspaceScopeId(state: {
  activeSessionId: SessionId | null
  sessions: SessionSummary[]
  snapshots: Record<string, CanonicalSessionSnapshot>
}): WorkspaceScopeId | null {
  const sid = state.activeSessionId
  if (!sid) return null
  const ws =
    state.snapshots[sid]?.summary.workspace ??
    state.sessions.find((s) => s.session_id === sid)?.workspace
  return ws && ws.kind !== 'unbound' ? ws.scope_id : null
}

export function createIdeWorkspaceSlice<T extends IdeWorkspaceSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): IdeWorkspaceSlice {
  const reconcileSeqByScope = new Map<string, number>()

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  return {
    ideActiveScopeId: null,
    ideBucketsByScope: {},
    ideCheckoutSigByScope: {},
    ideCheckoutWarningByPath: {},
    ideExpandedDirs: {},
    ideDiffMode: false,
    ideTreeCollapsed: readStoredIdeTreeCollapsed(false),
    ideSidebarTab: 'files',
    ideTreeFocusNonce: 0,
    ideConsumedTreeFocusNonce: 0,
    ideSearchFocusNonce: 0,
    ideQuickOpenNonce: 0,
    ideConsumedQuickOpenNonce: 0,
    ideGitStatusByScope: {},
    ideWorkingDiffByKey: {},

    syncIdeWorkspaceScope: (nextScopeId) => {
      let lazyReconcile: {
        scopeId: WorkspaceScopeId
        nextSig: string
        worktreeChanged: boolean
      } | null = null

      set((s) => {
        if (s.ideActiveScopeId === nextScopeId) return {} as Partial<T>
        const nextBuckets = { ...s.ideBucketsByScope }

        const virtualTabs = s.ideOpenTabs.filter(isVirtualPath)
        const scopedTabs = s.ideOpenTabs.filter((p) => !isVirtualPath(p))
        const contentSplit = splitRecord(s.ideContentByPath)
        const draftsSplit = splitRecord(s.ideDraftsByPath)
        const shaSplit = splitRecord(s.ideShaByPath)
        const byteSplit = splitRecord(s.ideByteLengthByPath)
        const conflictSplit = splitRecord(s.ideConflictByPath)
        const backupSplit = splitRecord(s.ideCandidateBackupByPath)
        const errSplit = splitRecord(s.ideFileErrorByPath)
        const truncSplit = splitRecord(s.ideTruncatedByPath)
        const warningSplit = splitRecord(s.ideCheckoutWarningByPath)

        const clearedTransient: Partial<T> = {
          ideLoadingPath: s.ideLoadingPath && isVirtualPath(s.ideLoadingPath) ? s.ideLoadingPath : null,
          ideSavingPath: s.ideSavingPath && isVirtualPath(s.ideSavingPath) ? s.ideSavingPath : null,
          ideJumpTarget: s.ideJumpTarget && isVirtualPath(s.ideJumpTarget.path) ? s.ideJumpTarget : null,
          ideJumpColTarget:
            s.ideJumpColTarget && isVirtualPath(s.ideJumpColTarget.path) ? s.ideJumpColTarget : null,
        } as Partial<T>

        // Preserve tabs (and their transient jump/load targets) seeded synchronously alongside initial activeSessionId assignment.
        if (
          s.ideActiveScopeId === null &&
          nextScopeId !== null &&
          !(nextScopeId in nextBuckets) &&
          scopedTabs.length > 0
        ) {
          const initialSig = s.ideCheckoutSigByScope[nextScopeId] ?? computeWorkspaceCheckoutSig(nextScopeId, s)
          return {
            ideActiveScopeId: nextScopeId,
            ...(initialSig
              ? { ideCheckoutSigByScope: { ...s.ideCheckoutSigByScope, [nextScopeId]: initialSig } }
              : {}),
          } as Partial<T>
        }

        // Save outgoing scope's state into its isolated bucket (LRU capped at MAX_IDE_SCOPE_BUCKETS).
        let cappedBuckets = nextBuckets
        if (s.ideActiveScopeId) {
          const outgoingSig =
            s.ideCheckoutSigByScope[s.ideActiveScopeId] ?? computeWorkspaceCheckoutSig(s.ideActiveScopeId, s)
          cappedBuckets = upsertRecordWithLru(
            nextBuckets,
            s.ideActiveScopeId,
            {
              ideOpenTabs: scopedTabs,
              ideActivePath:
                s.ideActivePath && !isVirtualPath(s.ideActivePath) ? s.ideActivePath : null,
              ideContentByPath: contentSplit.scoped,
              ideDraftsByPath: draftsSplit.scoped,
              ideShaByPath: shaSplit.scoped,
              ideByteLengthByPath: byteSplit.scoped,
              ideConflictByPath: conflictSplit.scoped,
              ideCandidateBackupByPath: backupSplit.scoped,
              ideFileErrorByPath: errSplit.scoped,
              ideTruncatedByPath: truncSplit.scoped,
              ideCheckoutWarningByPath: warningSplit.scoped,
              ideCheckoutSig: outgoingSig,
              ideExpandedDirs: { ...s.ideExpandedDirs },
              ideDiffMode: s.ideDiffMode,
            },
            MAX_IDE_SCOPE_BUCKETS,
          )
        }

        // Hydrate incoming scope's bucket while keeping virtual `attached/*` preview tabs intact.
        const target = nextScopeId ? (cappedBuckets[nextScopeId] ?? emptyBucket()) : emptyBucket()
        let hydratedSha = { ...shaSplit.virtual, ...target.ideShaByPath }
        let hydratedBackup = { ...backupSplit.virtual, ...target.ideCandidateBackupByPath }
        let hydratedWarnings = { ...warningSplit.virtual, ...(target.ideCheckoutWarningByPath ?? {}) }

        // Lazy background bucket reconciliation (`S -> null -> S`) if bucket signature lags current checkoutSig.
        if (nextScopeId) {
          const currentSig = computeWorkspaceCheckoutSig(nextScopeId, s)
          const bucketSig = target.ideCheckoutSig ?? s.ideCheckoutSigByScope[nextScopeId] ?? null
          if (target.ideOpenTabs.length > 0 && currentSig && bucketSig && bucketSig !== currentSig) {
            const prevWt = parseWorktreeIdFromCheckoutSig(bucketSig)
            const nextWt = parseWorktreeIdFromCheckoutSig(currentSig)
            const wtChanged = Boolean(prevWt) && Boolean(nextWt) && prevWt !== nextWt
            lazyReconcile = { scopeId: nextScopeId, nextSig: currentSig, worktreeChanged: wtChanged }
            if (wtChanged) {
              const fc = failCloseDirtyTabsForWorktreeChange(
                {
                  ...target,
                  ideCheckoutWarningByPath: target.ideCheckoutWarningByPath ?? {},
                },
                parseBranchFromCheckoutSig(currentSig) || null,
              )
              hydratedSha = { ...shaSplit.virtual, ...fc.ideShaByPath }
              hydratedBackup = { ...backupSplit.virtual, ...fc.ideCandidateBackupByPath }
              hydratedWarnings = { ...warningSplit.virtual, ...fc.ideCheckoutWarningByPath }
            }
          }
        }

        const mergedTabs = [...virtualTabs, ...target.ideOpenTabs]
        const nextActivePath =
          target.ideActivePath ??
          (s.ideActivePath && isVirtualPath(s.ideActivePath) ? s.ideActivePath : mergedTabs[mergedTabs.length - 1] ?? null)

        return {
          ...clearedTransient,
          ideActiveScopeId: nextScopeId,
          ideBucketsByScope: cappedBuckets,
          ideOpenTabs: mergedTabs,
          ideActivePath: nextActivePath,
          ideContentByPath: { ...contentSplit.virtual, ...target.ideContentByPath },
          ideDraftsByPath: { ...draftsSplit.virtual, ...target.ideDraftsByPath },
          ideShaByPath: hydratedSha,
          ideByteLengthByPath: { ...byteSplit.virtual, ...target.ideByteLengthByPath },
          ideConflictByPath: { ...conflictSplit.virtual, ...target.ideConflictByPath },
          ideCandidateBackupByPath: hydratedBackup,
          ideFileErrorByPath: { ...errSplit.virtual, ...target.ideFileErrorByPath },
          ideTruncatedByPath: { ...truncSplit.virtual, ...target.ideTruncatedByPath },
          ideCheckoutWarningByPath: hydratedWarnings,
          ideExpandedDirs: { ...target.ideExpandedDirs },
          ideDiffMode: target.ideDiffMode,
        } as Partial<T>
      })

      if (lazyReconcile) {
        const pending = lazyReconcile as {
          scopeId: WorkspaceScopeId
          nextSig: string
          worktreeChanged: boolean
        }
        void get().reconcileIdeTabsForCheckout(pending.scopeId, pending.nextSig, {
          force: true,
          reason: pending.worktreeChanged ? 'worktree_changed' : 'branch_changed',
        })
      }
    },

    reconcileIdeTabsForCheckout: async (scopeId, nextSig, opts) => {
      if (!nextSig) return
      const s0 = get()
      const prevSig = s0.ideCheckoutSigByScope[scopeId] ?? null
      if (!opts?.force && prevSig === nextSig) return

      // Initial signature capture on first mount (unless explicit worktree/branch change or forced).
      if (
        prevSig === null &&
        !opts?.force &&
        opts?.reason !== 'worktree_changed' &&
        opts?.reason !== 'branch_changed'
      ) {
        set((s) => ({
          ideCheckoutSigByScope: { ...s.ideCheckoutSigByScope, [scopeId]: nextSig },
        }) as Partial<T>)
        return
      }

      const prevWtId = parseWorktreeIdFromCheckoutSig(prevSig)
      const nextWtId = parseWorktreeIdFromCheckoutSig(nextSig)
      const prevBranch = parseBranchFromCheckoutSig(prevSig)
      const nextBranchRaw = parseBranchFromCheckoutSig(nextSig)
      const prevHead = parseHeadOidFromCheckoutSig(prevSig)
      const nextHead = parseHeadOidFromCheckoutSig(nextSig)

      // Passive hydration refinement (filling previously-empty sig components with no conflicting values)
      // upgrades the recorded signature in place without spuriously wiping the file tree cache.
      if (!opts?.force && !opts?.reason && prevSig !== null) {
        const wtConflict = Boolean(prevWtId) && Boolean(nextWtId) && prevWtId !== nextWtId
        const branchConflict = Boolean(prevBranch) && Boolean(nextBranchRaw) && prevBranch !== nextBranchRaw
        const headConflict = Boolean(prevHead) && Boolean(nextHead) && prevHead !== nextHead
        if (!wtConflict && !branchConflict && !headConflict) {
          set((s) => ({
            ideCheckoutSigByScope: { ...s.ideCheckoutSigByScope, [scopeId]: nextSig },
          }) as Partial<T>)
          return
        }
      }

      const worktreeChanged =
        opts?.reason === 'worktree_changed' ||
        (Boolean(prevWtId) && Boolean(nextWtId) && prevWtId !== nextWtId)
      const nextBranch = nextBranchRaw || null

      // Snapshot pre-reconcile tabs & SHAs BEFORE fail-closing dirty tabs on worktree change.
      const isActiveBefore = s0.ideActiveScopeId === scopeId
      const bucketBefore = s0.ideBucketsByScope[scopeId]
      const scopedTabs = isActiveBefore
        ? s0.ideOpenTabs.filter((p) => !isVirtualPath(p))
        : (bucketBefore?.ideOpenTabs ?? []).filter((p) => !isVirtualPath(p))
      const prevShaByPath: Record<string, string> = isActiveBefore
        ? { ...s0.ideShaByPath }
        : { ...(bucketBefore?.ideShaByPath ?? {}) }

      // Synchronously record nextSig, clear cached file tree / diffs / transient IDE state,
      // and immediately fail-close dirty tabs if the worktree changed (blocks Scenario 4 same-SHA overwrite).
      set((s) => {
        const prefix = `${scopeId}:`
        const nextFilesByKey: typeof s.workspaceFilesByKey = {}
        for (const [k, v] of Object.entries(s.workspaceFilesByKey)) {
          if (!k.startsWith(prefix)) nextFilesByKey[k] = v
        }
        const nextWorkingDiff: typeof s.ideWorkingDiffByKey = {}
        for (const [k, v] of Object.entries(s.ideWorkingDiffByKey)) {
          if (!k.startsWith(prefix)) nextWorkingDiff[k] = v
        }
        const basePatch: Partial<T> = {
          ideCheckoutSigByScope: { ...s.ideCheckoutSigByScope, [scopeId]: nextSig },
          workspaceFilesByKey: nextFilesByKey,
          workspaceTreeVersionByScope: {
            ...s.workspaceTreeVersionByScope,
            [scopeId]: (s.workspaceTreeVersionByScope[scopeId] ?? 0) + 1,
          },
          ideWorkingDiffByKey: nextWorkingDiff,
        } as Partial<T>

        if (s.ideActiveScopeId === scopeId) {
          const fc = worktreeChanged
            ? failCloseDirtyTabsForWorktreeChange(
                {
                  ideOpenTabs: s.ideOpenTabs,
                  ideActivePath: s.ideActivePath,
                  ideContentByPath: s.ideContentByPath,
                  ideDraftsByPath: s.ideDraftsByPath,
                  ideShaByPath: s.ideShaByPath,
                  ideByteLengthByPath: s.ideByteLengthByPath,
                  ideConflictByPath: s.ideConflictByPath,
                  ideCandidateBackupByPath: s.ideCandidateBackupByPath,
                  ideFileErrorByPath: s.ideFileErrorByPath,
                  ideTruncatedByPath: s.ideTruncatedByPath,
                  ideCheckoutWarningByPath: s.ideCheckoutWarningByPath,
                },
                nextBranch,
              )
            : null
          return {
            ...basePatch,
            ideLoadingPath: s.ideLoadingPath && isVirtualPath(s.ideLoadingPath) ? s.ideLoadingPath : null,
            ideSavingPath: s.ideSavingPath && isVirtualPath(s.ideSavingPath) ? s.ideSavingPath : null,
            ideJumpTarget: s.ideJumpTarget && isVirtualPath(s.ideJumpTarget.path) ? s.ideJumpTarget : null,
            ideJumpColTarget:
              s.ideJumpColTarget && isVirtualPath(s.ideJumpColTarget.path) ? s.ideJumpColTarget : null,
            ...(fc ?? {}),
          } as Partial<T>
        }

        const bgBucket = s.ideBucketsByScope[scopeId]
        if (!bgBucket) return basePatch
        const bgFc = worktreeChanged
          ? failCloseDirtyTabsForWorktreeChange(
              {
                ...bgBucket,
                ideCheckoutWarningByPath: bgBucket.ideCheckoutWarningByPath ?? {},
              },
              nextBranch,
            )
          : null
        return {
          ...basePatch,
          ideBucketsByScope: {
            ...s.ideBucketsByScope,
            [scopeId]: {
              ...bgBucket,
              ideCheckoutSig: nextSig,
              ...(bgFc ?? {}),
            },
          },
        } as Partial<T>
      })

      if (scopedTabs.length === 0) return

      const sAfter = get()
      const matchingSessionId =
        opts?.sessionId ??
        (sAfter.activeSessionId && resolveActiveWorkspaceScopeId(sAfter) === scopeId
          ? sAfter.activeSessionId
          : (sAfter.sessions.find(
              (sess) => sess.workspace.kind !== 'unbound' && sess.workspace.scope_id === scopeId,
            )?.session_id ?? sAfter.activeSessionId))
      if (!matchingSessionId) return

      const client = sAfter.client
      const seq = (reconcileSeqByScope.get(scopeId) ?? 0) + 1
      reconcileSeqByScope.set(scopeId, seq)
      const isCurrent = () => get().client === client && reconcileSeqByScope.get(scopeId) === seq

      const results = await Promise.all<CheckoutProbeResult>(
        scopedTabs.map(async (relPath) => {
          try {
            const res = await client.query({
              op: 'read_workspace_file',
              session_id: matchingSessionId,
              scope_id: scopeId,
              rel_path: relPath,
              max_bytes: RECONCILE_SINGLE_FRAME_MAX_BYTES,
            })
            if (!isCurrent()) return { relPath, status: 'error' }
            if (res.op === 'workspace_file_content') {
              if (!res.file.truncated) {
                return {
                  relPath,
                  status: 'exists',
                  contentUtf8: res.file.content_utf8,
                  sha256: res.file.sha256,
                  byteLength: utf8Encoder.encode(res.file.content_utf8).byteLength,
                  truncated: false,
                }
              }
              if (res.file.size_bytes <= MAX_CHUNKED_FILE_BYTES) {
                const chunked = await readWorkspaceFileChunked(
                  client,
                  matchingSessionId,
                  scopeId,
                  relPath,
                  isCurrent,
                  { fileTooLarge: i18n.t('ide.fileTooLarge'), conflict: i18n.t('ide.conflictNotice') },
                )
                if (chunked) {
                  return {
                    relPath,
                    status: 'exists',
                    contentUtf8: chunked.contentUtf8,
                    sha256: chunked.sha256,
                    byteLength: chunked.byteLength,
                    truncated: false,
                  }
                }
              }
              return {
                relPath,
                status: 'exists',
                contentUtf8: res.file.content_utf8,
                sha256: res.file.sha256,
                byteLength: res.file.size_bytes,
                truncated: res.file.truncated,
              }
            }
            return { relPath, status: 'error' }
          } catch (err) {
            const pe = normalizeProtocolError(err)
            if (pe.code === 'not_found' || /not found|enoent|no such file/i.test(pe.message)) {
              return { relPath, status: 'missing' }
            }
            return { relPath, status: 'error' }
          }
        }),
      )

      if (!isCurrent()) return

      set((s) => {
        if (s.ideActiveScopeId === scopeId) {
          const reconciled = applyCheckoutProbeResults(
            {
              ideOpenTabs: s.ideOpenTabs,
              ideActivePath: s.ideActivePath,
              ideContentByPath: s.ideContentByPath,
              ideDraftsByPath: s.ideDraftsByPath,
              ideShaByPath: s.ideShaByPath,
              ideByteLengthByPath: s.ideByteLengthByPath,
              ideConflictByPath: s.ideConflictByPath,
              ideCandidateBackupByPath: s.ideCandidateBackupByPath,
              ideFileErrorByPath: s.ideFileErrorByPath,
              ideTruncatedByPath: s.ideTruncatedByPath,
              ideCheckoutWarningByPath: s.ideCheckoutWarningByPath,
            },
            results,
            { prevShaByPath, worktreeChanged, nextBranch },
          )
          return reconciled as Partial<T>
        }
        const bgBucket = s.ideBucketsByScope[scopeId]
        if (!bgBucket) return {} as Partial<T>
        const reconciled = applyCheckoutProbeResults(
          {
            ...bgBucket,
            ideCheckoutWarningByPath: bgBucket.ideCheckoutWarningByPath ?? {},
          },
          results,
          { prevShaByPath, worktreeChanged, nextBranch },
        )
        return {
          ideBucketsByScope: {
            ...s.ideBucketsByScope,
            [scopeId]: {
              ...bgBucket,
              ...reconciled,
              ideCheckoutSig: nextSig,
            },
          },
        } as Partial<T>
      })
    },

    clearIdeCheckoutWarning: (relPath) =>
      set((s) => {
        if (!(relPath in s.ideCheckoutWarningByPath)) return {} as Partial<T>
        const next = { ...s.ideCheckoutWarningByPath }
        delete next[relPath]
        return { ideCheckoutWarningByPath: next } as Partial<T>
      }),

    onLinkedWorktreeBound: (scopeId) => onLinkedWorktreeBound(get, scopeId),

    resetIdeWorkspaceScopeState: (nextScopeId) => {
      reconcileSeqByScope.clear()
      set({
        ideActiveScopeId: nextScopeId,
        ideBucketsByScope: {},
        ideCheckoutSigByScope: {},
        ideCheckoutWarningByPath: {},
        ideExpandedDirs: {},
        ideDiffMode: false,
        ideTreeCollapsed: readStoredIdeTreeCollapsed(false),
        ideSidebarTab: 'files',
        ideTreeFocusNonce: 0,
        ideConsumedTreeFocusNonce: 0,
        ideQuickOpenNonce: 0,
        ideConsumedQuickOpenNonce: 0,
        ideGitStatusByScope: {},
        ideWorkingDiffByKey: {},
      } as Partial<T>)
    },

    clearIdeScopeBucket: (scopeId) => {
      reconcileSeqByScope.delete(scopeId)
      set((s) => {
        const nextBuckets = { ...s.ideBucketsByScope }
        delete nextBuckets[scopeId]
        const nextCheckoutSigs = { ...s.ideCheckoutSigByScope }
        delete nextCheckoutSigs[scopeId]
        const nextGitStatus = { ...s.ideGitStatusByScope }
        delete nextGitStatus[scopeId]
        const nextDiffByKey: typeof s.ideWorkingDiffByKey = {}
        const diffPrefix = `${scopeId}:`
        for (const [k, v] of Object.entries(s.ideWorkingDiffByKey)) {
          if (!k.startsWith(diffPrefix)) nextDiffByKey[k] = v
        }
        const clearingActive = s.ideActiveScopeId === scopeId
        return {
          ideBucketsByScope: nextBuckets,
          ideCheckoutSigByScope: nextCheckoutSigs,
          ideGitStatusByScope: nextGitStatus,
          ideWorkingDiffByKey: nextDiffByKey,
          ...(clearingActive
            ? { ideActiveScopeId: null, ideExpandedDirs: {}, ideDiffMode: false, ideCheckoutWarningByPath: {} }
            : {}),
        } as Partial<T>
      })
      ;(
        get() as unknown as { onWorkspaceUnbound?: (workspaceScopeId: WorkspaceScopeId) => void }
      ).onWorkspaceUnbound?.(scopeId)
    },

    setIdeExpandedDirs: (next) =>
      set((s) => ({
        ideExpandedDirs: typeof next === 'function' ? next(s.ideExpandedDirs) : next,
      }) as Partial<T>),

    expandIdeDirForScope: (scopeId, relDir) => {
      const prefixes = ancestorDirPrefixes(relDir)
      if (prefixes.length === 0) return []
      set((s) => {
        const expandedPatch: Record<string, boolean> = {}
        for (const dir of prefixes) expandedPatch[dir] = true
        if (s.ideActiveScopeId === scopeId) {
          return { ideExpandedDirs: { ...s.ideExpandedDirs, ...expandedPatch } } as Partial<T>
        }
        const bucket = s.ideBucketsByScope[scopeId] ?? emptyBucket()
        return {
          ideBucketsByScope: upsertRecordWithLru(
            s.ideBucketsByScope,
            scopeId,
            { ...bucket, ideExpandedDirs: { ...bucket.ideExpandedDirs, ...expandedPatch } },
            MAX_IDE_SCOPE_BUCKETS,
          ),
        } as Partial<T>
      })
      return prefixes
    },

    toggleIdeExpandedDir: (relDir) => {
      const nextOpen = !get().ideExpandedDirs[relDir]
      set((s) => ({ ideExpandedDirs: { ...s.ideExpandedDirs, [relDir]: nextOpen } }) as Partial<T>)
      return nextOpen
    },

    collapseAllIdeDirs: () => set({ ideExpandedDirs: {} } as Partial<T>),

    setIdeDiffMode: (open) => set({ ideDiffMode: open } as Partial<T>),

    setIdeTreeCollapsed: (collapsed) => {
      writeStoredIdeTreeCollapsed(collapsed)
      set((s) => ({
        ideTreeCollapsed: collapsed,
        ...(collapsed ? { ideConsumedTreeFocusNonce: s.ideTreeFocusNonce } : {}),
      }) as Partial<T>)
    },

    setIdeSidebarTab: (tab) =>
      set((s) => ({
        ideSidebarTab: tab,
        ...(tab !== 'files' ? { ideConsumedTreeFocusNonce: s.ideTreeFocusNonce } : {}),
      }) as Partial<T>),

    markIdeTreeFocusConsumed: (nonce) =>
      set((s) => {
        const clamped = Math.min(nonce, s.ideTreeFocusNonce)
        return clamped > s.ideConsumedTreeFocusNonce
          ? ({ ideConsumedTreeFocusNonce: clamped } as Partial<T>)
          : ({} as Partial<T>)
      }),

    toggleIdeFileTree: () => {
      const s = get()
      if (!resolveActiveWorkspaceScopeId(s)) return
      const activeTab =
        s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null
      const isIdeOpen = s.sidecarOpen && activeTab?.kind === 'ide' && !s.focusMode && s.activeView === 'chat'

      if (!isIdeOpen) {
        if (s.activeView !== 'chat') s.setActiveView('chat')
        s.openWorkbenchTab('ide')
        writeStoredIdeTreeCollapsed(false)
        set((cur) => ({
          focusMode: false,
          ideTreeCollapsed: false,
          ideSidebarTab: 'files',
          ideTreeFocusNonce: cur.ideTreeFocusNonce + 1,
        }) as Partial<T>)
        return
      }

      if (s.ideTreeCollapsed) {
        writeStoredIdeTreeCollapsed(false)
        set((cur) => ({
          focusMode: false,
          ideTreeCollapsed: false,
          ideSidebarTab: 'files',
          ideTreeFocusNonce: cur.ideTreeFocusNonce + 1,
        }) as Partial<T>)
        return
      }

      if (s.ideSidebarTab !== 'files') {
        set((cur) => ({
          focusMode: false,
          ideTreeCollapsed: false,
          ideSidebarTab: 'files',
          ideTreeFocusNonce: cur.ideTreeFocusNonce + 1,
        }) as Partial<T>)
        return
      }

      writeStoredIdeTreeCollapsed(true)
      set((cur) => ({
        ideTreeCollapsed: true,
        ideConsumedTreeFocusNonce: cur.ideTreeFocusNonce,
      }) as Partial<T>)
    },

    requestIdeWorkspaceSearch: () => {
      const s = get()
      if (resolveActiveWorkspaceScopeId(s)) {
        const activeTab =
          s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null
        if (s.activeView !== 'chat') s.setActiveView('chat')
        if (!s.sidecarOpen || activeTab?.kind !== 'ide') {
          s.openWorkbenchTab('ide')
        }
      }
      if (get().ideTreeCollapsed) writeStoredIdeTreeCollapsed(false)
      set((cur) => ({
        focusMode: false,
        ideSidebarTab: 'search',
        ideTreeCollapsed: false,
        ideConsumedTreeFocusNonce: cur.ideTreeFocusNonce,
        ideSearchFocusNonce: cur.ideSearchFocusNonce + 1,
      }) as Partial<T>)
    },

    requestIdeQuickOpen: () => {
      const s = get()
      if (resolveActiveWorkspaceScopeId(s)) {
        const activeTab =
          s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId) ?? s.workbenchTabs[0] ?? null
        if (s.activeView !== 'chat') s.setActiveView('chat')
        if (!s.sidecarOpen || activeTab?.kind !== 'ide') {
          s.openWorkbenchTab('ide')
        }
      }
      set((cur) => ({ focusMode: false, ideQuickOpenNonce: cur.ideQuickOpenNonce + 1 }) as Partial<T>)
    },

    markIdeQuickOpenConsumed: (nonce) =>
      set((s) => {
        const clamped = Math.min(nonce, s.ideQuickOpenNonce)
        return clamped > s.ideConsumedQuickOpenNonce
          ? ({ ideConsumedQuickOpenNonce: clamped } as Partial<T>)
          : ({} as Partial<T>)
      }),

    loadIdeGitStatus: async (scopeId) => {
      const client = get().client
      try {
        const res = await client.query({ op: 'get_git_working_status', workspace_scope_id: scopeId })
        if (get().client !== client || res.op !== 'git_working_status') return null
        set((s) => ({
          ideGitStatusByScope: { ...s.ideGitStatusByScope, [scopeId]: res.status },
        }) as Partial<T>)
        return res.status
      } catch {
        // Non-Git directory or unsupported backend stub: record null cleanly without noisy toast.
        if (get().client === client) {
          set((s) => ({
            ideGitStatusByScope: { ...s.ideGitStatusByScope, [scopeId]: null },
          }) as Partial<T>)
        }
        return null
      }
    },

    loadIdeWorkingDiff: async (scopeId, relPath, staged = false) => {
      const client = get().client
      const key = `${scopeId}:${relPath}:${staged ? 'staged' : 'wt'}`
      try {
        const res = await client.query({
          op: 'get_git_working_diff',
          workspace_scope_id: scopeId,
          rel_path: relPath,
          staged,
        })
        if (get().client !== client || res.op !== 'git_working_diff') return null
        set((s) => ({
          ideWorkingDiffByKey: { ...s.ideWorkingDiffByKey, [key]: res.entry },
        }) as Partial<T>)
        return res.entry
      } catch {
        if (get().client === client) {
          set((s) => ({
            ideWorkingDiffByKey: { ...s.ideWorkingDiffByKey, [key]: null },
          }) as Partial<T>)
        }
        return null
      }
    },

    createWorkspaceEntry: async (sessionId, scopeId, relPath, kind) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'create_workspace_entry',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
          kind,
        })
        if (get().client !== client || res.op !== 'workspace_entry_created') return false
        const parent = parentDirOf(res.rel_path)
        if (parent) {
          set((s) => ({ ideExpandedDirs: { ...s.ideExpandedDirs, [parent]: true } }) as Partial<T>)
        }
        await get().loadWorkspaceFiles(sessionId, scopeId, parent, { silent: true })
        if (parent !== null) {
          await get().loadWorkspaceFiles(sessionId, scopeId, null, { silent: true })
        }
        if (kind === 'file') {
          await get().openWorkspaceFile(sessionId, scopeId, res.rel_path)
        }
        return true
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return false
      }
    },

    renameWorkspaceEntry: async (sessionId, scopeId, fromRelPath, toRelPath) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'rename_workspace_entry',
          session_id: sessionId,
          scope_id: scopeId,
          from_rel_path: fromRelPath,
          to_rel_path: toRelPath,
        })
        if (get().client !== client || res.op !== 'workspace_entry_renamed') return false
        const fromPrefix = `${fromRelPath}/`
        const remapPath = (p: string) =>
          p === fromRelPath ? toRelPath : p.startsWith(fromPrefix) ? `${toRelPath}/${p.slice(fromPrefix.length)}` : p

        set((s) => {
          const nextFilesByKey = pruneWorkspaceFilesSubtree(s.workspaceFilesByKey, scopeId, fromRelPath)
          if (s.ideActiveScopeId !== scopeId) {
            const targetBucket = s.ideBucketsByScope[scopeId]
            return {
              workspaceFilesByKey: nextFilesByKey,
              ...(targetBucket
                ? {
                    ideBucketsByScope: {
                      ...s.ideBucketsByScope,
                      [scopeId]: applyRenameToBucket(targetBucket, fromRelPath, toRelPath),
                    },
                  }
                : {}),
            } as Partial<T>
          }
          return {
            workspaceFilesByKey: nextFilesByKey,
            ideOpenTabs: s.ideOpenTabs.map(remapPath),
            ideActivePath: s.ideActivePath ? remapPath(s.ideActivePath) : null,
            ideContentByPath: renamePathInRecord(s.ideContentByPath, fromRelPath, toRelPath),
            ideDraftsByPath: renamePathInRecord(s.ideDraftsByPath, fromRelPath, toRelPath),
            ideShaByPath: renamePathInRecord(s.ideShaByPath, fromRelPath, toRelPath),
            ideByteLengthByPath: renamePathInRecord(s.ideByteLengthByPath, fromRelPath, toRelPath),
            ideConflictByPath: renamePathInRecord(s.ideConflictByPath, fromRelPath, toRelPath),
            ideCandidateBackupByPath: renamePathInRecord(s.ideCandidateBackupByPath, fromRelPath, toRelPath),
            ideFileErrorByPath: renamePathInRecord(s.ideFileErrorByPath, fromRelPath, toRelPath),
            ideTruncatedByPath: renamePathInRecord(s.ideTruncatedByPath, fromRelPath, toRelPath),
            ideExpandedDirs: renamePathInRecord(s.ideExpandedDirs, fromRelPath, toRelPath),
          } as Partial<T>
        })

        const parent = parentDirOf(toRelPath)
        await get().loadWorkspaceFiles(sessionId, scopeId, parent, { silent: true })
        if (parent !== null) {
          await get().loadWorkspaceFiles(sessionId, scopeId, null, { silent: true })
        }
        return true
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return false
      }
    },

    inspectWorkspaceEntryForTrash: async (sessionId, scopeId, relPath) => {
      const client = get().client
      try {
        const res = await client.query({
          op: 'inspect_workspace_entry_for_trash',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
        })
        if (get().client !== client || res.op !== 'workspace_entry_trash_info') return null
        return res.info
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return null
      }
    },

    trashWorkspaceEntry: async (sessionId, scopeId, relPath) => {
      const client = get().client
      if (!client.trashWorkspaceEntry) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return false
      }
      try {
        await client.trashWorkspaceEntry({ sessionId, scopeId, relPath })
        if (get().client !== client) return false
        const prefix = `${relPath}/`
        set((s) => {
          const nextFilesByKey = pruneWorkspaceFilesSubtree(s.workspaceFilesByKey, scopeId, relPath)
          if (s.ideActiveScopeId !== scopeId) {
            const targetBucket = s.ideBucketsByScope[scopeId]
            return {
              workspaceFilesByKey: nextFilesByKey,
              ...(targetBucket
                ? {
                    ideBucketsByScope: {
                      ...s.ideBucketsByScope,
                      [scopeId]: applyTrashToBucket(targetBucket, relPath),
                    },
                  }
                : {}),
            } as Partial<T>
          }
          const nextTabs = s.ideOpenTabs.filter((p) => p !== relPath && !p.startsWith(prefix))
          const activeInvalidated =
            s.ideActivePath !== null && (s.ideActivePath === relPath || s.ideActivePath.startsWith(prefix))
          return {
            workspaceFilesByKey: nextFilesByKey,
            ideOpenTabs: nextTabs,
            ideActivePath: activeInvalidated ? (nextTabs[nextTabs.length - 1] ?? null) : s.ideActivePath,
            ideContentByPath: removePathFromRecord(s.ideContentByPath, relPath),
            ideDraftsByPath: removePathFromRecord(s.ideDraftsByPath, relPath),
            ideShaByPath: removePathFromRecord(s.ideShaByPath, relPath),
            ideByteLengthByPath: removePathFromRecord(s.ideByteLengthByPath, relPath),
            ideConflictByPath: removePathFromRecord(s.ideConflictByPath, relPath),
            ideCandidateBackupByPath: removePathFromRecord(s.ideCandidateBackupByPath, relPath),
            ideFileErrorByPath: removePathFromRecord(s.ideFileErrorByPath, relPath),
            ideTruncatedByPath: removePathFromRecord(s.ideTruncatedByPath, relPath),
            ideExpandedDirs: removePathFromRecord(s.ideExpandedDirs, relPath),
          } as Partial<T>
        })
        const parent = parentDirOf(relPath)
        await get().loadWorkspaceFiles(sessionId, scopeId, parent, { silent: true })
        if (parent !== null) {
          await get().loadWorkspaceFiles(sessionId, scopeId, null, { silent: true })
        }
        get().pushToast({ tone: 'ok', text: i18n.t('ide.trashedToast', { path: relPath }) })
        return true
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return false
      }
    },

    commitDroppedImport: async (req, targetRelDir) => {
      const client = get().client
      if (!client.commitDroppedImport) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return null
      }
      try {
        const res = await client.commitDroppedImport(req)
        if (get().client !== client) return null
        const prefixes = targetRelDir ? get().expandIdeDirForScope(req.scope_id, targetRelDir) : []
        if (prefixes.length > 0) {
          await Promise.all(
            prefixes.map((dir) => get().loadWorkspaceFiles(req.session_id, req.scope_id, dir, { silent: true })),
          )
        }
        await get().loadWorkspaceFiles(req.session_id, req.scope_id, null, { silent: true })
        const skipped = (res.skipped_protected_count ?? 0) + (res.skipped_symlink_count ?? 0)
        const aborted = res.conflict_aborted_paths ?? []
        if (aborted.length > 0) {
          get().pushToast({
            tone: 'err',
            code: 'conflict',
            text: i18n.t('ide.dropOverwriteCasConflictToast', { count: aborted.length }),
          })
        } else if (skipped > 0) {
          get().pushToast({
            tone: 'info',
            text: i18n.t('ide.dropSkippedSummaryToast', {
              imported: res.imported_count ?? 0,
              skipped,
            }),
          })
        } else if ((res.imported_count ?? 0) > 0) {
          get().pushToast({
            tone: 'ok',
            text: i18n.t('ide.dropImportedToast', { count: res.imported_count ?? 0 }),
          })
        }
        return res
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return null
      }
    },
  }
}
