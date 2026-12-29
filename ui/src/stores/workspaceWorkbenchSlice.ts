// ADE-CORE-P2 Wave P2-B Workspace Workbench Store Slice:
// - Worktree pre-warm pool status/warm/release (`2..=3` slots)
// - Multi-repo `WorkspaceSet` (`primary + linked <= 8`, independent scope roots, `<alias>://rel/path`)
// - Hardened `SafeClone` (URL allowlist blocking `ext::`, `file://`, `fd::`, `http://`, `-flag`, `@` userinfo)
// - Zero-body `UnifiedThreads` multi-facet index (`Running`, `NeedsYou`, `VerifyAlert`, `Failed`, `Workspace`, `Engine`)
// - Zero-jargon 6-domain `Doctor` (`network_connectivity`, closed-set `AllowlistedFixId`, zero raw errno/OSStatus)
import {
  MAX_LINKED_WORKSPACE_ROOTS,
  MAX_UNIFIED_THREADS_LIMIT,
  type AllowlistedFixId,
  type BackendId,
  type CloneProgressEvent,
  type DoctorCheckItem,
  type DoctorDomain,
  type DoctorReport,
  type LinkedWorkspaceRoot,
  type ProtocolError,
  type StreamDeltaEvent,
  type ThreadStatusFacet,
  type UnifiedThreadRow,
  type UuidV7,
  type WorkspaceScopeId,
  type WorkspaceSetView,
  type WorktreeId,
  type WorktreePoolSlotView,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, type HexClient } from '@/transport/client'

export const EMPTY_WORKTREE_POOL_SLOTS: readonly WorktreePoolSlotView[] = Object.freeze([])
export const EMPTY_WORKSPACE_SETS: readonly WorkspaceSetView[] = Object.freeze([])
export const EMPTY_UNIFIED_THREADS: readonly UnifiedThreadRow[] = Object.freeze([])
export const EMPTY_DOCTOR_CHECKS: readonly DoctorCheckItem[] = Object.freeze([])

export const DOCTOR_DOMAINS: readonly DoctorDomain[] = Object.freeze([
  'runtime_and_sandbox',
  'git_ssh_auth',
  'cli_acp_engines',
  'keychain_and_secrets',
  'disk_and_build_cache',
  'network_connectivity',
] as const)

export const ALLOWLISTED_FIX_IDS: readonly AllowlistedFixId[] = Object.freeze([
  'prune_diag_cache',
  'refresh_probe_cache',
  'open_keychain_access_guide',
  'reinit_worktree_pool_slot',
  'reset_stale_socket',
  'open_cli_login_escape_hatch',
] as const)

const ALLOWLISTED_FIX_SET: ReadonlySet<string> = new Set(ALLOWLISTED_FIX_IDS)
const WORKSPACE_ALIAS_RE = /^[a-z0-9_-]{1,32}$/
const FORBIDDEN_CLONE_SEGMENTS = new Set(['.git', 'hooks', '.githooks', 'core.hookspath'])

export function isAllowlistedDoctorFix(fixId: string): fixId is AllowlistedFixId {
  return ALLOWLISTED_FIX_SET.has(fixId)
}

export function validateWorkspaceAlias(alias: string): boolean {
  return WORKSPACE_ALIAS_RE.test(alias)
}

export function formatCrossRepoUri(alias: string, relPath = 'src/index.ts'): string {
  const cleanRel = relPath.replace(/^\/+/, '')
  return `${alias}://${cleanRel}`
}

export type SafeCloneUrlErrorCode =
  | 'empty'
  | 'too_long'
  | 'whitespace_or_control'
  | 'leading_dash'
  | 'forbidden_scheme'
  | 'https_userinfo_forbidden'
  | 'invalid_host'
  | 'invalid_path'

export type SafeCloneUrlResult = { ok: true } | { ok: false; code: SafeCloneUrlErrorCode }

function validCloneAtom(s: string): boolean {
  return (
    s.length > 0 &&
    !s.startsWith('-') &&
    !s.includes('..') &&
    s !== '.' &&
    /^[A-Za-z0-9._-]+$/.test(s)
  )
}

function validCloneHost(s: string): boolean {
  if (s.length === 0 || s.length > 253) return false
  return s.split('.').every((part) => validCloneAtom(part) && part.length <= 63 && !part.endsWith('-') && !part.includes('_'))
}

function validCloneAuthority(s: string): boolean {
  const colonIdx = s.indexOf(':')
  if (colonIdx < 0) return validCloneHost(s)
  if (s.indexOf(':', colonIdx + 1) >= 0) return false
  const host = s.slice(0, colonIdx)
  const portStr = s.slice(colonIdx + 1)
  if (!/^\d+$/.test(portStr)) return false
  const port = Number(portStr)
  return validCloneHost(host) && Number.isInteger(port) && port >= 1 && port <= 65535
}

/**
 * Fail-closed SafeClone URL validator strictly aligned with `crates/hex-desktop/src/bridge/validation.rs`.
 * Permits ONLY `https://<host>/<path>` (no userinfo `@`), `ssh://<user>@<host>[:port]/<path>`,
 * and `git@<host>:<owner>/<repo>[.git]`.
 */
export function validateSafeCloneUrl(raw: string): SafeCloneUrlResult {
  if (raw.length === 0) return { ok: false, code: 'empty' }
  if (raw.length > 512) return { ok: false, code: 'too_long' }
  if (raw.startsWith('-')) return { ok: false, code: 'leading_dash' }
  const lower = raw.toLowerCase()
  if (
    lower.startsWith('ext::') ||
    lower.startsWith('file://') ||
    lower.startsWith('fd::') ||
    lower.startsWith('http://')
  ) {
    return { ok: false, code: 'forbidden_scheme' }
  }
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f) || /\s/.test(raw[i])) {
      return { ok: false, code: 'whitespace_or_control' }
    }
  }

  let pathPart = ''
  if (raw.startsWith('https://')) {
    const rest = raw.slice('https://'.length)
    const slash = rest.indexOf('/')
    if (slash < 1) return { ok: false, code: 'invalid_path' }
    const authority = rest.slice(0, slash)
    if (authority.includes('@')) return { ok: false, code: 'https_userinfo_forbidden' }
    if (!validCloneAuthority(authority)) return { ok: false, code: 'invalid_host' }
    pathPart = rest.slice(slash + 1)
  } else if (raw.startsWith('ssh://')) {
    const rest = raw.slice('ssh://'.length)
    const slash = rest.indexOf('/')
    if (slash < 1) return { ok: false, code: 'invalid_path' }
    const login = rest.slice(0, slash)
    const at = login.indexOf('@')
    if (at < 1 || login.indexOf('@', at + 1) >= 0) return { ok: false, code: 'invalid_host' }
    const user = login.slice(0, at)
    const authority = login.slice(at + 1)
    if (!validCloneAtom(user) || !validCloneAuthority(authority)) {
      return { ok: false, code: 'invalid_host' }
    }
    pathPart = rest.slice(slash + 1)
  } else if (raw.startsWith('git@')) {
    const rest = raw.slice('git@'.length)
    const colon = rest.indexOf(':')
    if (colon < 1) return { ok: false, code: 'invalid_host' }
    const host = rest.slice(0, colon)
    pathPart = rest.slice(colon + 1)
    if (!validCloneHost(host) || !pathPart.includes('/')) {
      return { ok: false, code: 'invalid_path' }
    }
  } else {
    return { ok: false, code: 'forbidden_scheme' }
  }

  const segments = pathPart.split('/')
  if (segments.length === 0) return { ok: false, code: 'invalid_path' }
  for (const seg of segments) {
    if (!validCloneAtom(seg) || FORBIDDEN_CLONE_SEGMENTS.has(seg.toLowerCase())) {
      return { ok: false, code: 'invalid_path' }
    }
  }
  return { ok: true }
}

/** Strips raw OS/POSIX errno or Keychain OSStatus tokens so Doctor never shows raw jargon. */
export function sanitizeDoctorDetail(detail: string): string {
  return detail
    .replace(/\b(?:-34018|-25300|-25293|EACCES|ENOENT|EPERM|ECONNREFUSED|ETIMEDOUT|OSStatus\s*-?\d+)\b/gi, '')
    .replace(/\s{2,}/g, ' ')
    .trim()
}

export function generateCanonicalUuidV7(): UuidV7 {
  const b = new Uint8Array(16)
  const ms = Date.now()
  b[0] = Math.floor(ms / 0x10000000000) & 0xff
  b[1] = Math.floor(ms / 0x100000000) & 0xff
  b[2] = (ms >>> 24) & 0xff
  b[3] = (ms >>> 16) & 0xff
  b[4] = (ms >>> 8) & 0xff
  b[5] = ms & 0xff
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(b.subarray(6))
  } else {
    for (let i = 6; i < 16; i += 1) b[i] = Math.floor(Math.random() * 256)
  }
  b[6] = (b[6] & 0x0f) | 0x70
  b[8] = (b[8] & 0x3f) | 0x80
  const hex = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

export interface UnifiedThreadsFilter {
  statusFacet: ThreadStatusFacet | null
  workspaceScopeId: WorkspaceScopeId | null
  backendId: BackendId | null
}

export interface WorkspaceWorkbenchSlice {
  worktreePoolByScope: Record<
    WorkspaceScopeId,
    { slots: WorktreePoolSlotView[]; lowDiskPaused: boolean }
  >
  workspaceSets: WorkspaceSetView[]
  workspaceSetsLoaded: boolean
  cloneProgressById: Record<UuidV7, CloneProgressEvent>
  activeCloneId: UuidV7 | null
  safeCloneDialogOpen: boolean
  unifiedThreads: UnifiedThreadRow[]
  unifiedThreadsNextCursor: string | null
  unifiedThreadsHasMore: boolean
  unifiedThreadsFilter: UnifiedThreadsFilter
  unifiedThreadsLoadedFilterKey: string | null
  unifiedThreadsOpen: boolean
  doctorReport: DoctorReport | null
  doctorModalOpen: boolean
  doctorApplyingFixId: AllowlistedFixId | null
  doctorLastFixSummary: string | null
  workbenchP2BusyByKey: Record<string, boolean>
  workbenchP2Error: ProtocolError | null

  refreshWorktreePoolStatus: (scopeId: WorkspaceScopeId) => Promise<WorktreePoolSlotView[]>
  warmWorktreePool: (
    scopeId: WorkspaceScopeId,
    targetSlots?: number | null,
  ) => Promise<WorktreePoolSlotView[]>
  releaseWorktreePoolSlot: (
    scopeId: WorkspaceScopeId,
    worktreeId: WorktreeId,
  ) => Promise<boolean>
  refreshWorkspaceSets: () => Promise<WorkspaceSetView[]>
  upsertWorkspaceSet: (input: {
    setId?: UuidV7 | null
    displayName: string
    primaryScopeId: WorkspaceScopeId
    linkedRoots: LinkedWorkspaceRoot[]
  }) => Promise<WorkspaceSetView | null>
  deleteWorkspaceSet: (setId: UuidV7) => Promise<boolean>
  setSafeCloneDialogOpen: (open: boolean) => void
  cloneRepository: (input: {
    repositoryUrl: string
    parentWorkspaceScopeId: WorkspaceScopeId
    targetDirName: string
    shallow?: boolean
  }) => Promise<UuidV7 | null>
  applyCloneProgressStreamDelta: (
    delta: Extract<StreamDeltaEvent, { kind: 'clone_progress' }>,
  ) => void
  setUnifiedThreadsOpen: (open: boolean) => void
  setUnifiedThreadsFilter: (patch: Partial<UnifiedThreadsFilter>) => void
  refreshUnifiedThreads: (opts?: { append?: boolean }) => Promise<UnifiedThreadRow[]>
  setDoctorModalOpen: (open: boolean) => void
  runDoctorChecks: (includeAiGuidance?: boolean) => Promise<DoctorReport | null>
  applyDoctorFix: (
    fixId: AllowlistedFixId,
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<boolean>
  clearWorkbenchP2Error: () => void
  resetWorkspaceWorkbenchTransient: () => void
  resetWorkspaceWorkbenchState: () => void
}

export function unifiedThreadsFilterKey(filter: UnifiedThreadsFilter): string {
  return `${filter.statusFacet ?? 'all'}|${filter.workspaceScopeId ?? 'all'}|${filter.backendId ?? 'all'}`
}

export interface WorkspaceWorkbenchSliceHost extends WorkspaceWorkbenchSlice {
  client: HexClient
}

export function createWorkspaceWorkbenchSlice<T extends WorkspaceWorkbenchSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): WorkspaceWorkbenchSlice {
  const reqSeq = new Map<string, number>()
  const busyKeys = new Set<string>()

  const bump = (key: string): number => {
    const next = (reqSeq.get(key) ?? 0) + 1
    reqSeq.set(key, next)
    return next
  }

  const isFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && reqSeq.get(key) === seq

  const setBusy = (key: string, busy: boolean) => {
    if (busy) busyKeys.add(key)
    else busyKeys.delete(key)
    set((s) => {
      const next = { ...s.workbenchP2BusyByKey }
      if (busy) next[key] = true
      else delete next[key]
      return { workbenchP2BusyByKey: next } as Partial<T>
    })
  }

  return {
    worktreePoolByScope: {},
    workspaceSets: [],
    workspaceSetsLoaded: false,
    cloneProgressById: {},
    activeCloneId: null,
    safeCloneDialogOpen: false,
    unifiedThreads: [],
    unifiedThreadsNextCursor: null,
    unifiedThreadsHasMore: false,
    unifiedThreadsFilter: { statusFacet: null, workspaceScopeId: null, backendId: null },
    unifiedThreadsLoadedFilterKey: null,
    unifiedThreadsOpen: false,
    doctorReport: null,
    doctorModalOpen: false,
    doctorApplyingFixId: null,
    doctorLastFixSummary: null,
    workbenchP2BusyByKey: {},
    workbenchP2Error: null,

    refreshWorktreePoolStatus: async (scopeId) => {
      const busyKey = `pool:${scopeId}`
      if (busyKeys.has(busyKey)) return get().worktreePoolByScope[scopeId]?.slots ?? []
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'get_worktree_pool_status',
          workspace_scope_id: scopeId,
        })
        if (!isFresh(busyKey, seq, client) || res.op !== 'worktree_pool_status') return []
        const slots = res.slots ?? []
        set((s) => ({
          worktreePoolByScope: {
            ...s.worktreePoolByScope,
            [scopeId]: { slots, lowDiskPaused: Boolean(res.low_disk_paused) },
          },
          workbenchP2Error: null,
        }) as Partial<T>)
        return slots
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ workbenchP2Error: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return []
      } finally {
        setBusy(busyKey, false)
      }
    },

    warmWorktreePool: async (scopeId, targetSlots = 2) => {
      const busyKey = `pool-warm:${scopeId}`
      if (busyKeys.has(busyKey)) return []
      const client = get().client
      setBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'warm_worktree_pool',
          workspace_scope_id: scopeId,
          target_slots: targetSlots,
        })
        if (get().client !== client || res.op !== 'worktree_pool_warmed') return []
        const slots = res.slots ?? []
        set((s) => ({
          worktreePoolByScope: {
            ...s.worktreePoolByScope,
            [scopeId]: { slots, lowDiskPaused: Boolean(res.low_disk_paused) },
          },
          workbenchP2Error: null,
        }) as Partial<T>)
        return slots
      } catch (err) {
        if (get().client === client) {
          set({ workbenchP2Error: normalizeProtocolError(err) } as Partial<T>)
        }
        return []
      } finally {
        setBusy(busyKey, false)
      }
    },

    releaseWorktreePoolSlot: async (scopeId, worktreeId) => {
      const busyKey = `pool-release:${worktreeId}`
      if (busyKeys.has(busyKey)) return false
      const client = get().client
      setBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'release_worktree_pool_slot',
          workspace_scope_id: scopeId,
          worktree_id: worktreeId,
        })
        if (get().client !== client || res.op !== 'worktree_pool_slot_released') return false
        await get().refreshWorktreePoolStatus(scopeId)
        return true
      } catch (err) {
        if (get().client === client) {
          set({ workbenchP2Error: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        setBusy(busyKey, false)
      }
    },

    refreshWorkspaceSets: async () => {
      const busyKey = 'workspace_sets:list'
      if (busyKeys.has(busyKey)) return get().workspaceSets
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({ op: 'list_workspace_sets' })
        if (!isFresh(busyKey, seq, client) || res.op !== 'workspace_set_list') return get().workspaceSets
        const sets = res.sets ?? []
        set({ workspaceSets: sets, workspaceSetsLoaded: true, workbenchP2Error: null } as Partial<T>)
        return sets
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({
            workspaceSetsLoaded: true,
            workbenchP2Error: pe.code === 'unsupported' ? null : pe,
          } as Partial<T>)
        }
        return get().workspaceSets
      } finally {
        setBusy(busyKey, false)
      }
    },

    upsertWorkspaceSet: async ({ setId, displayName, primaryScopeId, linkedRoots }) => {
      if (linkedRoots.length > MAX_LINKED_WORKSPACE_ROOTS) {
        set({
          workbenchP2Error: {
            code: 'validation_failed',
            message: i18n.t('p2b.workspaceSetMaxLinked', { max: MAX_LINKED_WORKSPACE_ROOTS }),
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const seenAliases = new Set<string>()
      const seenScopes = new Set<string>([primaryScopeId])
      for (const root of linkedRoots) {
        if (!validateWorkspaceAlias(root.alias) || seenAliases.has(root.alias)) {
          set({
            workbenchP2Error: {
              code: 'validation_failed',
              message: i18n.t('p2b.workspaceSetAliasInvalid'),
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          } as Partial<T>)
          return null
        }
        if (seenScopes.has(root.workspace_scope_id)) {
          set({
            workbenchP2Error: {
              code: 'validation_failed',
              message: i18n.t('p2b.workspaceSetDuplicate'),
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          } as Partial<T>)
          return null
        }
        seenAliases.add(root.alias)
        seenScopes.add(root.workspace_scope_id)
      }
      const busyKey = `workspace_set:save:${setId ?? 'new'}`
      if (busyKeys.has(busyKey)) return null
      const client = get().client
      setBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'upsert_workspace_set',
          set_id: setId ?? null,
          display_name: displayName.trim(),
          primary_scope_id: primaryScopeId,
          linked_roots: linkedRoots,
        })
        if (get().client !== client || res.op !== 'workspace_set_saved') return null
        const saved = res.set
        set((s) => {
          const exists = s.workspaceSets.some((item) => item.set_id === saved.set_id)
          return {
            workspaceSets: exists
              ? s.workspaceSets.map((item) => (item.set_id === saved.set_id ? saved : item))
              : [...s.workspaceSets, saved],
            workspaceSetsLoaded: true,
            workbenchP2Error: null,
          } as Partial<T>
        })
        return saved
      } catch (err) {
        if (get().client === client) {
          set({ workbenchP2Error: normalizeProtocolError(err) } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    deleteWorkspaceSet: async (setId) => {
      const busyKey = `workspace_set:del:${setId}`
      if (busyKeys.has(busyKey)) return false
      const client = get().client
      setBusy(busyKey, true)
      try {
        const res = await client.command({ op: 'delete_workspace_set', set_id: setId })
        if (get().client !== client || res.op !== 'workspace_set_deleted') return false
        set((s) => ({
          workspaceSets: s.workspaceSets.filter((item) => item.set_id !== setId),
          workbenchP2Error: null,
        }) as Partial<T>)
        return true
      } catch (err) {
        if (get().client === client) {
          set({ workbenchP2Error: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        setBusy(busyKey, false)
      }
    },

    setSafeCloneDialogOpen: (safeCloneDialogOpen) => {
      set({ safeCloneDialogOpen } as Partial<T>)
    },

    cloneRepository: async ({ repositoryUrl, parentWorkspaceScopeId, targetDirName, shallow = false }) => {
      const check = validateSafeCloneUrl(repositoryUrl)
      if (!check.ok) {
        set({
          workbenchP2Error: {
            code: 'validation_failed',
            message: `Blocked unsafe repository URL (${check.code})`,
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const trimmedDir = targetDirName.trim()
      if (!trimmedDir || trimmedDir.startsWith('.') || trimmedDir.includes('/') || trimmedDir.includes('\\') || trimmedDir.includes('..')) {
        set({
          workbenchP2Error: {
            code: 'validation_failed',
            message: 'Invalid target folder name',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const busyKey = 'clone:active'
      if (busyKeys.has(busyKey)) return null
      const cloneId = generateCanonicalUuidV7()
      const client = get().client
      setBusy(busyKey, true)
      set((s) => ({
        activeCloneId: cloneId,
        cloneProgressById: {
          ...s.cloneProgressById,
          [cloneId]: {
            clone_id: cloneId,
            stage: 'starting',
            percent: 0,
            message: '',
            updated_at_ms: Date.now(),
          },
        },
        workbenchP2Error: null,
      }) as Partial<T>)
      try {
        const res = await client.command({
          op: 'clone_repository',
          clone_id: cloneId,
          repository_url: repositoryUrl,
          parent_workspace_scope_id: parentWorkspaceScopeId,
          target_dir_name: trimmedDir,
          shallow,
        })
        if (get().client !== client || res.op !== 'repository_clone_started') return null
        return res.clone_id
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            workbenchP2Error: pe,
            cloneProgressById: {
              ...s.cloneProgressById,
              [cloneId]: {
                clone_id: cloneId,
                stage: 'failed',
                percent: 0,
                message: formatProtocolErrorMessage(pe),
                updated_at_ms: Date.now(),
              },
            },
          }) as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    applyCloneProgressStreamDelta: (delta) => {
      set((s) => ({
        cloneProgressById: {
          ...s.cloneProgressById,
          [delta.event.clone_id]: delta.event,
        },
      }) as Partial<T>)
    },

    setUnifiedThreadsOpen: (unifiedThreadsOpen) => {
      if (!unifiedThreadsOpen) {
        const patch: Partial<WorkspaceWorkbenchSlice> = {
          unifiedThreadsOpen: false,
          unifiedThreads: [],
          unifiedThreadsNextCursor: null,
          unifiedThreadsHasMore: false,
          unifiedThreadsLoadedFilterKey: null,
        }
        set(patch as Partial<T>)
        return
      }
      set({ unifiedThreadsOpen: true } as Partial<T>)
    },

    setUnifiedThreadsFilter: (patch) => {
      set((s) => ({
        unifiedThreadsFilter: { ...s.unifiedThreadsFilter, ...patch },
      }) as Partial<T>)
    },

    refreshUnifiedThreads: async (opts) => {
      const append = Boolean(opts?.append)
      const busyKey = 'unified_threads:list'
      // INV-V45-12: Only skip concurrent append pagination; non-append filter changes ALWAYS
      // supersede stale in-flight requests via `seq` so fast filter switches never drop.
      if (append && busyKeys.has(busyKey)) return get().unifiedThreads
      const client = get().client
      const seq = bump(busyKey)
      const filter = get().unifiedThreadsFilter
      const filterKey = unifiedThreadsFilterKey(filter)
      const cursor = append ? get().unifiedThreadsNextCursor : null
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'list_unified_threads',
          status_facet: filter.statusFacet,
          workspace_scope_id: filter.workspaceScopeId,
          backend_id: filter.backendId,
          cursor,
          limit: MAX_UNIFIED_THREADS_LIMIT,
        })
        if (!isFresh(busyKey, seq, client) || res.op !== 'unified_thread_list') {
          return get().unifiedThreads
        }
        const incoming = res.rows ?? []
        set((s) => ({
          unifiedThreads: append ? [...s.unifiedThreads, ...incoming] : incoming,
          unifiedThreadsNextCursor: res.next_cursor ?? null,
          unifiedThreadsHasMore: Boolean(res.has_more),
          unifiedThreadsLoadedFilterKey: filterKey,
          workbenchP2Error: null,
        }) as Partial<T>)
        return get().unifiedThreads
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ workbenchP2Error: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return get().unifiedThreads
      } finally {
        if (isFresh(busyKey, seq, client)) {
          setBusy(busyKey, false)
        }
      }
    },

    setDoctorModalOpen: (doctorModalOpen) => {
      set({ doctorModalOpen } as Partial<T>)
    },

    runDoctorChecks: async (includeAiGuidance = false) => {
      const busyKey = 'doctor:run'
      if (busyKeys.has(busyKey)) return get().doctorReport
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'run_doctor_checks',
          include_ai_guidance: includeAiGuidance,
        })
        if (!isFresh(busyKey, seq, client) || res.op !== 'doctor_report') return null
        set({ doctorReport: res.report, workbenchP2Error: null } as Partial<T>)
        return res.report
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ workbenchP2Error: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    applyDoctorFix: async (fixId, workspaceScopeId = null) => {
      if (!isAllowlistedDoctorFix(fixId)) return false
      const busyKey = `doctor:fix:${fixId}`
      if (busyKeys.has(busyKey)) return false
      const client = get().client
      setBusy(busyKey, true)
      set({ doctorApplyingFixId: fixId, workbenchP2Error: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'apply_doctor_fix',
          fix_id: fixId,
          workspace_scope_id: workspaceScopeId,
        })
        if (get().client !== client || res.op !== 'doctor_fix_applied') return false
        set({
          doctorLastFixSummary: sanitizeDoctorDetail(res.summary ?? ''),
          workbenchP2Error: null,
        } as Partial<T>)
        void get().runDoctorChecks(false)
        return Boolean(res.applied)
      } catch (err) {
        if (get().client === client) {
          set({ workbenchP2Error: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        setBusy(busyKey, false)
        set({ doctorApplyingFixId: null } as Partial<T>)
      }
    },

    clearWorkbenchP2Error: () => set({ workbenchP2Error: null } as Partial<T>),

    resetWorkspaceWorkbenchTransient: () => {
      reqSeq.clear()
      busyKeys.clear()
      set({
        workbenchP2BusyByKey: {},
        workbenchP2Error: null,
        doctorApplyingFixId: null,
      } as Partial<T>)
    },

    resetWorkspaceWorkbenchState: () => {
      reqSeq.clear()
      busyKeys.clear()
      const patch: Partial<WorkspaceWorkbenchSlice> = {
        worktreePoolByScope: {},
        workspaceSets: [],
        workspaceSetsLoaded: false,
        cloneProgressById: {},
        activeCloneId: null,
        safeCloneDialogOpen: false,
        unifiedThreads: [],
        unifiedThreadsNextCursor: null,
        unifiedThreadsHasMore: false,
        unifiedThreadsFilter: { statusFacet: null, workspaceScopeId: null, backendId: null },
        unifiedThreadsLoadedFilterKey: null,
        unifiedThreadsOpen: false,
        doctorReport: null,
        doctorModalOpen: false,
        doctorApplyingFixId: null,
        doctorLastFixSummary: null,
        workbenchP2BusyByKey: {},
        workbenchP2Error: null,
      }
      set(patch as Partial<T>)
    },
  }
}
