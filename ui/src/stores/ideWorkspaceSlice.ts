// V38-UI-IDE-CM6: Scope-bucketed IDE Workspace State (`INV-V38-IDE-03`) + Tree CRUD / Trash / Diff / Drop actions.
// Keeps `ui/src/store.ts` net delta <= +25 L while isolating open tabs, active path, drafts,
// SHAs, expanded directories, and diff mode strictly per `WorkspaceScopeId`.
import type {
  CommitDroppedImportRequest,
  CommitDroppedImportResult,
  DiffFileEntry,
  GitWorkingStatus,
  SessionId,
  SessionSummary,
  CanonicalSessionSnapshot,
  TrashInspectResult,
  WorkspaceEntryKind,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { normalizeProtocolError, type HexClient } from '@/transport/client'
import { upsertRecordWithLru } from './streamDeltaCoalescer'
import type { WorkbenchIdeExtensions } from './workbenchSlice'
import type { W3Slice, W3SliceHost } from './w3Types'

export const MAX_IDE_SCOPE_BUCKETS = 3 as const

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
  ideExpandedDirs: Record<string, boolean>
  ideDiffMode: boolean
}

export interface IdeWorkspaceSlice {
  ideActiveScopeId: WorkspaceScopeId | null
  ideBucketsByScope: Record<string, IdeScopeBucket>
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
    focusMode?: boolean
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
    ideExpandedDirs: removePathFromRecord(bucket.ideExpandedDirs, relPath),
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
  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: pe.message, code: pe.code })
    return pe
  }

  return {
    ideActiveScopeId: null,
    ideBucketsByScope: {},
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

        // Preserve tabs seeded synchronously alongside initial activeSessionId assignment.
        if (
          s.ideActiveScopeId === null &&
          nextScopeId !== null &&
          !(nextScopeId in nextBuckets) &&
          scopedTabs.length > 0
        ) {
          return { ideActiveScopeId: nextScopeId } as Partial<T>
        }

        // Save outgoing scope's state into its isolated bucket (LRU capped at MAX_IDE_SCOPE_BUCKETS).
        let cappedBuckets = nextBuckets
        if (s.ideActiveScopeId) {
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
              ideExpandedDirs: { ...s.ideExpandedDirs },
              ideDiffMode: s.ideDiffMode,
            },
            MAX_IDE_SCOPE_BUCKETS,
          )
        }

        // Hydrate incoming scope's bucket while keeping virtual `attached/*` preview tabs intact.
        const target = nextScopeId ? (cappedBuckets[nextScopeId] ?? emptyBucket()) : emptyBucket()
        const mergedTabs = [...virtualTabs, ...target.ideOpenTabs]
        const nextActivePath =
          target.ideActivePath ??
          (s.ideActivePath && isVirtualPath(s.ideActivePath) ? s.ideActivePath : mergedTabs[mergedTabs.length - 1] ?? null)

        return {
          ideActiveScopeId: nextScopeId,
          ideBucketsByScope: cappedBuckets,
          ideOpenTabs: mergedTabs,
          ideActivePath: nextActivePath,
          ideContentByPath: { ...contentSplit.virtual, ...target.ideContentByPath },
          ideDraftsByPath: { ...draftsSplit.virtual, ...target.ideDraftsByPath },
          ideShaByPath: { ...shaSplit.virtual, ...target.ideShaByPath },
          ideByteLengthByPath: { ...byteSplit.virtual, ...target.ideByteLengthByPath },
          ideConflictByPath: { ...conflictSplit.virtual, ...target.ideConflictByPath },
          ideCandidateBackupByPath: { ...backupSplit.virtual, ...target.ideCandidateBackupByPath },
          ideFileErrorByPath: { ...errSplit.virtual, ...target.ideFileErrorByPath },
          ideTruncatedByPath: { ...truncSplit.virtual, ...target.ideTruncatedByPath },
          ideExpandedDirs: { ...target.ideExpandedDirs },
          ideDiffMode: target.ideDiffMode,
        } as Partial<T>
      })
    },

    resetIdeWorkspaceScopeState: (nextScopeId) =>
      set({
        ideActiveScopeId: nextScopeId,
        ideBucketsByScope: {},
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
      } as Partial<T>),

    clearIdeScopeBucket: (scopeId) => {
      set((s) => {
        const nextBuckets = { ...s.ideBucketsByScope }
        delete nextBuckets[scopeId]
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
          ideGitStatusByScope: nextGitStatus,
          ideWorkingDiffByKey: nextDiffByKey,
          ...(clearingActive
            ? { ideActiveScopeId: null, ideExpandedDirs: {}, ideDiffMode: false }
            : {}),
        } as Partial<T>
      })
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
