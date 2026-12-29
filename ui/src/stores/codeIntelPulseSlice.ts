// ADE-CORE-P2 Wave P2-A Store Slice:
// - Scale-to-Zero LSP queries (`lsp_goto_definition`, `lsp_hover`, `lsp_find_references`, `get_lsp_host_status`)
// - Dual-segment `<= 1K Token` RepoMap snapshot (`static <= 600t` L1 + `dynamic <= 400t` L3)
// - Fullstack VerifyPulse envelope (`RootCauseCard` + D57 2-round identical-fingerprint circuit breaker)
// - Data-driven 90% Shadow Precompact status indicator
import {
  MAX_REPO_MAP_DYNAMIC_TOKENS,
  MAX_REPO_MAP_STATIC_TOKENS,
  MAX_REPO_MAP_TOKENS,
  type BotId,
  type LspHostStatus,
  type LspHoverResult,
  type LspInstanceSummary,
  type LspLocation,
  type LspPosition,
  type ProtocolError,
  type ProviderCacheProfile,
  type RepoMapSnapshot,
  type RootCauseCard,
  type SessionId,
  type ShadowPrecompactStatus,
  type StreamDeltaEvent,
  type VerifyPulseEnvelope,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, type HexClient } from '@/transport/client'
import { upsertRecordWithLru } from './streamDeltaCoalescer'

export const MAX_REPO_MAP_SCOPES = 2 as const
export const MAX_LSP_CACHE_ENTRIES = 48 as const

export const EMPTY_LSP_LOCATIONS: readonly LspLocation[] = Object.freeze([])
export const EMPTY_LSP_INSTANCES: readonly LspInstanceSummary[] = Object.freeze([])
export const EMPTY_VERIFY_PULSE_CARDS: readonly RootCauseCard[] = Object.freeze([])
export const EMPTY_SHADOW_PRECOMPACT_STATUSES: readonly ShadowPrecompactStatus[] = Object.freeze([])
export const EMPTY_CODE_INTEL_BUSY_MAP: Readonly<Record<string, boolean>> = Object.freeze({})

export const MAX_REPO_MAP_MENTIONED_PATHS_UI = 64 as const

const REPO_MAP_INDEXABLE_EXTS: ReadonlySet<string> = new Set([
  'rs',
  'ts',
  'tsx',
  'mts',
  'cts',
  'js',
  'jsx',
  'mjs',
  'cjs',
  'go',
  'py',
  'swift',
  'cc',
  'cpp',
  'cxx',
  'hpp',
  'h',
  'c',
  'm',
  'mm',
])

const REPO_MAP_BLOCKED_SEGMENTS: ReadonlySet<string> = new Set([
  '.',
  '..',
  '.git',
  '.hg',
  '.svn',
  '.hexagon',
  '.ssh',
  '.gnupg',
  '.aws',
  '.kube',
  '.docker',
  '.azure',
  '.gcloud',
  '.1password',
  '.env',
  '.npmrc',
  '.netrc',
  '.pypirc',
  '.yarnrc',
  '.yarnrc.yml',
  '.git-credentials',
  '.pgpass',
  '.my.cnf',
  'node_modules',
  'target',
  '__pycache__',
])

function hasPathControlChar(raw: string): boolean {
  for (let i = 0; i < raw.length; i += 1) {
    const c = raw.charCodeAt(i)
    if (c <= 0x1f || (c >= 0x7f && c <= 0x9f)) return true
  }
  return false
}

/**
 * V42-P1-3 (INV-V42-07): Filters `mentioned_paths` for `GetRepoMap` strictly to safe,
 * RepoMap-indexable source extensions, dropping virtual `attached/*` and high-risk segments
 * and capping at 64 items.
 */
export function filterRepoMapMentionedPaths(
  paths: readonly string[] | undefined,
  maxItems = MAX_REPO_MAP_MENTIONED_PATHS_UI,
): string[] {
  if (!paths || paths.length === 0) return []
  const cap = Math.max(0, Math.min(MAX_REPO_MAP_MENTIONED_PATHS_UI, maxItems))
  const seen = new Set<string>()
  const out: string[] = []
  for (const raw of paths) {
    if (out.length >= cap) break
    const trimmed = raw.trim()
    if (!trimmed || trimmed.length > 512 || trimmed.startsWith('/') || trimmed.includes('\\') || hasPathControlChar(trimmed)) {
      continue
    }
    if (trimmed.startsWith('attached/')) continue
    const segments = trimmed.split('/')
    if (segments.some((seg) => !seg || seg.length > 255)) continue
    const blocked = segments.some((seg) => {
      const lower = seg.toLowerCase()
      return REPO_MAP_BLOCKED_SEGMENTS.has(lower) || lower.startsWith('.env.')
    })
    if (blocked) continue
    const fileName = segments[segments.length - 1]
    const dotIdx = fileName.lastIndexOf('.')
    if (dotIdx <= 0 || dotIdx === fileName.length - 1) continue
    const ext = fileName.slice(dotIdx + 1).toLowerCase()
    if (!REPO_MAP_INDEXABLE_EXTS.has(ext)) continue
    if (seen.has(trimmed)) continue
    seen.add(trimmed)
    out.push(trimmed)
  }
  return out
}

export interface ProviderCacheProfileMeta {
  providerLabel: string
  ttlLabel: string
  effectiveTtlMs: number
}

export const PROVIDER_CACHE_PROFILE_META: Readonly<Record<ProviderCacheProfile, ProviderCacheProfileMeta>> =
  Object.freeze({
    anthropic5m: { providerLabel: 'Anthropic', ttlLabel: '5m', effectiveTtlMs: 300_000 },
    anthropic1h: { providerLabel: 'Anthropic', ttlLabel: '1h', effectiveTtlMs: 3_600_000 },
    open_ai_in_memory: { providerLabel: 'OpenAI', ttlLabel: '5m', effectiveTtlMs: 300_000 },
    open_ai30m: { providerLabel: 'OpenAI', ttlLabel: '30m', effectiveTtlMs: 1_800_000 },
    open_ai12h: { providerLabel: 'OpenAI', ttlLabel: '12h', effectiveTtlMs: 43_200_000 },
    open_ai24h: { providerLabel: 'OpenAI', ttlLabel: '24h', effectiveTtlMs: 86_400_000 },
    gemini_implicit5m: { providerLabel: 'Gemini', ttlLabel: '5m', effectiveTtlMs: 300_000 },
    gemini_explicit60m: { providerLabel: 'Gemini', ttlLabel: '60m', effectiveTtlMs: 3_600_000 },
  })

export function formatProviderCacheProfileLabel(profile: ProviderCacheProfile | undefined): string {
  const key: ProviderCacheProfile = profile ?? 'anthropic5m'
  const meta = PROVIDER_CACHE_PROFILE_META[key]
  return `${meta.providerLabel} ${meta.ttlLabel}`
}

export function lspPositionKey(
  scopeId: WorkspaceScopeId,
  relPath: string,
  pos: LspPosition,
): string {
  return `${scopeId}:${relPath}:${pos.line}:${pos.character}`
}

export function computeRepoMapTokenStats(snapshot: RepoMapSnapshot | null | undefined) {
  const staticTokens = snapshot?.static_segment?.estimated_tokens ?? 0
  const dynamicTokens = snapshot?.dynamic_segment?.estimated_tokens ?? 0
  const totalTokens = snapshot?.total_estimated_tokens ?? staticTokens + dynamicTokens
  return {
    staticTokens,
    dynamicTokens,
    totalTokens,
    staticBudget: MAX_REPO_MAP_STATIC_TOKENS,
    dynamicBudget: MAX_REPO_MAP_DYNAMIC_TOKENS,
    totalBudget: MAX_REPO_MAP_TOKENS,
    staticPct: Math.min(100, Math.round((staticTokens / MAX_REPO_MAP_STATIC_TOKENS) * 100)),
    dynamicPct: Math.min(100, Math.round((dynamicTokens / MAX_REPO_MAP_DYNAMIC_TOKENS) * 100)),
    totalPct: Math.min(100, Math.round((totalTokens / MAX_REPO_MAP_TOKENS) * 100)),
  }
}

export interface CodeIntelPulseSlice {
  lspHoverByKey: Record<string, LspHoverResult | null>
  lspDefinitionByKey: Record<string, LspLocation[]>
  lspReferencesByKey: Record<string, LspLocation[]>
  lspReferencesTruncatedByKey: Record<string, boolean>
  lspHostStatus: LspHostStatus | null
  repoMapByScope: Record<WorkspaceScopeId, RepoMapSnapshot | null>
  repoMapErrorByScope: Record<WorkspaceScopeId, string | null>
  repoMapDrawerOpen: boolean
  verifyPulseBySession: Record<SessionId, VerifyPulseEnvelope | null>
  shadowPrecompactBySession: Record<SessionId, ShadowPrecompactStatus[]>
  codeIntelBusyByKey: Record<string, boolean>
  codeIntelError: ProtocolError | null

  queryLspHover: (
    scopeId: WorkspaceScopeId,
    relPath: string,
    position: LspPosition,
  ) => Promise<LspHoverResult | null>
  queryLspGotoDefinition: (
    scopeId: WorkspaceScopeId,
    relPath: string,
    position: LspPosition,
  ) => Promise<LspLocation[]>
  queryLspFindReferences: (
    scopeId: WorkspaceScopeId,
    relPath: string,
    position: LspPosition,
    includeDeclaration?: boolean,
  ) => Promise<LspLocation[]>
  refreshLspHostStatus: () => Promise<LspHostStatus | null>
  refreshRepoMap: (
    scopeId: WorkspaceScopeId,
    opts?: { sessionId?: SessionId | null; mentionedPaths?: string[] },
  ) => Promise<RepoMapSnapshot | null>
  setRepoMapDrawerOpen: (open: boolean) => void
  refreshVerifyPulse: (sessionId: SessionId) => Promise<VerifyPulseEnvelope | null>
  refreshShadowPrecompactStatus: (
    sessionId: SessionId,
    botId?: BotId | null,
  ) => Promise<ShadowPrecompactStatus[]>
  applyCodeIntelStreamDelta: (
    delta: Extract<StreamDeltaEvent, { kind: 'verify_pulse_updated' | 'shadow_precompact_ready' }>,
  ) => void
  clearCodeIntelError: () => void
  resetCodeIntelPulseTransient: () => void
  resetCodeIntelPulseState: () => void
}

export interface CodeIntelPulseSliceHost extends CodeIntelPulseSlice {
  client: HexClient
}

export function createCodeIntelPulseSlice<T extends CodeIntelPulseSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): CodeIntelPulseSlice {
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
      const next = { ...s.codeIntelBusyByKey }
      if (busy) next[key] = true
      else delete next[key]
      return { codeIntelBusyByKey: next } as Partial<T>
    })
  }

  return {
    lspHoverByKey: {},
    lspDefinitionByKey: {},
    lspReferencesByKey: {},
    lspReferencesTruncatedByKey: {},
    lspHostStatus: null,
    repoMapByScope: {},
    repoMapErrorByScope: {},
    repoMapDrawerOpen: false,
    verifyPulseBySession: {},
    shadowPrecompactBySession: {},
    codeIntelBusyByKey: {},
    codeIntelError: null,

    queryLspHover: async (scopeId, relPath, position) => {
      const posKey = lspPositionKey(scopeId, relPath, position)
      const busyKey = `hover:${posKey}`
      if (busyKeys.has(busyKey)) return get().lspHoverByKey[posKey] ?? null
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'lsp_hover',
          workspace_scope_id: scopeId,
          rel_path: relPath,
          position,
        })
        if (!isFresh(busyKey, seq, client)) return null
        if (res.op !== 'lsp_hover_result') return null
        set((s) => ({
          lspHoverByKey: upsertRecordWithLru(s.lspHoverByKey, posKey, res.result, MAX_LSP_CACHE_ENTRIES),
          codeIntelError: null,
        }) as Partial<T>)
        return res.result
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    queryLspGotoDefinition: async (scopeId, relPath, position) => {
      const posKey = lspPositionKey(scopeId, relPath, position)
      const busyKey = `def:${posKey}`
      if (busyKeys.has(busyKey)) return get().lspDefinitionByKey[posKey] ?? []
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'lsp_goto_definition',
          workspace_scope_id: scopeId,
          rel_path: relPath,
          position,
        })
        if (!isFresh(busyKey, seq, client)) return []
        if (res.op !== 'lsp_locations') return []
        const locations = res.locations ?? []
        set((s) => ({
          lspDefinitionByKey: upsertRecordWithLru(
            s.lspDefinitionByKey,
            posKey,
            locations,
            MAX_LSP_CACHE_ENTRIES,
          ),
          codeIntelError: null,
        }) as Partial<T>)
        return locations
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return []
      } finally {
        setBusy(busyKey, false)
      }
    },

    queryLspFindReferences: async (scopeId, relPath, position, includeDeclaration = false) => {
      const posKey = lspPositionKey(scopeId, relPath, position)
      const busyKey = `refs:${posKey}`
      if (busyKeys.has(busyKey)) return get().lspReferencesByKey[posKey] ?? []
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'lsp_find_references',
          workspace_scope_id: scopeId,
          rel_path: relPath,
          position,
          include_declaration: includeDeclaration,
        })
        if (!isFresh(busyKey, seq, client)) return []
        if (res.op !== 'lsp_locations') return []
        const locations = res.locations ?? []
        set((s) => ({
          lspReferencesByKey: upsertRecordWithLru(
            s.lspReferencesByKey,
            posKey,
            locations,
            MAX_LSP_CACHE_ENTRIES,
          ),
          lspReferencesTruncatedByKey: upsertRecordWithLru(
            s.lspReferencesTruncatedByKey,
            posKey,
            Boolean(res.truncated),
            MAX_LSP_CACHE_ENTRIES,
          ),
          codeIntelError: null,
        }) as Partial<T>)
        return locations
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return []
      } finally {
        setBusy(busyKey, false)
      }
    },

    refreshLspHostStatus: async () => {
      const busyKey = 'lsp:host_status'
      if (busyKeys.has(busyKey)) return get().lspHostStatus
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({ op: 'get_lsp_host_status' })
        if (!isFresh(busyKey, seq, client)) return null
        if (res.op !== 'lsp_host_status') return null
        set({ lspHostStatus: res.status, codeIntelError: null } as Partial<T>)
        return res.status
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    refreshRepoMap: async (scopeId, opts) => {
      const busyKey = `repomap:${scopeId}`
      if (busyKeys.has(busyKey)) return get().repoMapByScope[scopeId] ?? null
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'get_repo_map',
          workspace_scope_id: scopeId,
          session_id: opts?.sessionId ?? null,
          mentioned_paths: filterRepoMapMentionedPaths(opts?.mentionedPaths),
        })
        if (!isFresh(busyKey, seq, client)) return null
        if (res.op !== 'repo_map_snapshot') return null
        set((s) => ({
          repoMapByScope: upsertRecordWithLru(
            s.repoMapByScope,
            scopeId,
            res.snapshot,
            MAX_REPO_MAP_SCOPES,
          ),
          repoMapErrorByScope: upsertRecordWithLru(
            s.repoMapErrorByScope,
            scopeId,
            null,
            MAX_REPO_MAP_SCOPES,
          ),
          codeIntelError: null,
        }) as Partial<T>)
        return res.snapshot
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            repoMapErrorByScope: {
              ...s.repoMapErrorByScope,
              [scopeId]: pe.code === 'unsupported' ? null : formatProtocolErrorMessage(pe),
            },
            codeIntelError: pe.code === 'unsupported' ? null : pe,
          }) as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    setRepoMapDrawerOpen: (repoMapDrawerOpen) => {
      set({ repoMapDrawerOpen } as Partial<T>)
    },

    refreshVerifyPulse: async (sessionId) => {
      const busyKey = `verify_pulse:${sessionId}`
      if (busyKeys.has(busyKey)) return get().verifyPulseBySession[sessionId] ?? null
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({ op: 'get_verify_pulse', session_id: sessionId })
        if (!isFresh(busyKey, seq, client)) return null
        if (res.op !== 'verify_pulse') return null
        const env = res.envelope ?? null
        set((s) => ({
          verifyPulseBySession: { ...s.verifyPulseBySession, [sessionId]: env },
          codeIntelError: null,
        }) as Partial<T>)
        return env
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    refreshShadowPrecompactStatus: async (sessionId, botId) => {
      const busyKey = `shadow_precompact:${sessionId}`
      if (busyKeys.has(busyKey)) return get().shadowPrecompactBySession[sessionId] ?? []
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'get_shadow_precompact_status',
          session_id: sessionId,
          bot_id: botId ?? null,
        })
        if (!isFresh(busyKey, seq, client)) return []
        if (res.op !== 'shadow_precompact_status') return []
        const statuses = res.statuses ?? []
        set((s) => ({
          shadowPrecompactBySession: { ...s.shadowPrecompactBySession, [sessionId]: statuses },
          codeIntelError: null,
        }) as Partial<T>)
        return statuses
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({ codeIntelError: pe.code === 'unsupported' ? null : pe } as Partial<T>)
        }
        return []
      } finally {
        setBusy(busyKey, false)
      }
    },

    applyCodeIntelStreamDelta: (delta) => {
      if (delta.kind === 'verify_pulse_updated') {
        set((s) => ({
          verifyPulseBySession: {
            ...s.verifyPulseBySession,
            [delta.session_id]: delta.envelope,
          },
        }) as Partial<T>)
        return
      }
      if (delta.kind === 'shadow_precompact_ready') {
        set((s) => {
          const prev = s.shadowPrecompactBySession[delta.session_id] ?? []
          const exists = prev.some((item) => item.bot_id === delta.status.bot_id)
          const next = exists
            ? prev.map((item) => (item.bot_id === delta.status.bot_id ? delta.status : item))
            : [...prev, delta.status]
          return {
            shadowPrecompactBySession: {
              ...s.shadowPrecompactBySession,
              [delta.session_id]: next,
            },
          } as Partial<T>
        })
      }
    },

    clearCodeIntelError: () => {
      set({ codeIntelError: null } as Partial<T>)
    },

    resetCodeIntelPulseTransient: () => {
      reqSeq.clear()
      busyKeys.clear()
      set({ codeIntelBusyByKey: {}, codeIntelError: null, repoMapErrorByScope: {} } as Partial<T>)
    },

    resetCodeIntelPulseState: () => {
      reqSeq.clear()
      busyKeys.clear()
      const patch: Partial<CodeIntelPulseSlice> = {
        lspHoverByKey: {},
        lspDefinitionByKey: {},
        lspReferencesByKey: {},
        lspReferencesTruncatedByKey: {},
        lspHostStatus: null,
        repoMapByScope: {},
        repoMapErrorByScope: {},
        repoMapDrawerOpen: false,
        verifyPulseBySession: {},
        shadowPrecompactBySession: {},
        codeIntelBusyByKey: {},
        codeIntelError: null,
      }
      set(patch as Partial<T>)
    },
  }
}
