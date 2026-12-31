// Wave P1-C Store Slice:
// - P1-6A: `ConnectionSupervisor` state + cross-disconnect recovery summary card (never silent write replay)
// - P1-6B: D61 single-writer Chat <-> Native CLI lease FSM, Claude rule-drift ContextEpoch hint,
//   and Tier 0 declarative CLI adapter manifests CRUD with client-side security validation.
import {
  MAX_CLI_MANIFEST_JSON_BYTES,
  containsPlaintextCredential,
  isValidSha256Hex,
  type AgentBackendStatus,
  type BotId,
  type CliAdapterManifest,
  type CliInteropLeaseState,
  type CliInteropLeaseView,
  type CliInteropReconcileSummary,
  type CommandResponse,
  type EpochInheritMode,
  type EpochRotationScope,
  type EpochTriggerSource,
  type ProtocolError,
  type PtySessionSummary,
  type SessionId,
  type UuidV7,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeProtocolError,
  type ConnectionRecoverySummary,
  type ConnectionSupervisorState,
  type HexClient,
  type ResyncNotice,
} from '@/transport/client'

export const EMPTY_CLI_ADAPTER_MANIFESTS: readonly CliAdapterManifest[] = Object.freeze([])
export const EMPTY_CLI_BUSY_MAP: Readonly<Record<string, boolean>> = Object.freeze({})
export const INITIAL_CONNECTION_SUPERVISOR_STATE: ConnectionSupervisorState = Object.freeze({
  kind: 'connected',
  epoch: 0,
})

export const ALLOWED_TIER0_ENV_KEYS = Object.freeze(['LANG', 'LC_ALL'] as const)
const ALLOWED_TIER0_ENV_SET: ReadonlySet<string> = new Set(ALLOWED_TIER0_ENV_KEYS)

const MAX_CLI_MANIFEST_ARGS = 32
const MAX_CLI_MANIFEST_ENV_KEYS = 32
const MANIFEST_ID_RE = /^[A-Za-z0-9._-]{1,128}$/
const LITERAL_ATOM_RE = /^[A-Za-z0-9._-]+$/
const TRANSCRIPT_GLOB_RE = /^[A-Za-z0-9._/*?-]+$/
const UNICODE_CTRL_OR_FMT_RE = /\p{C}/u
const UNICODE_SEP_OR_SPACE_RE = /[\s\p{Z}]/u
const FORBIDDEN_INVISIBLE_OR_SLASH_CODEPOINTS = new Set([
  0x034f, // Combining Grapheme Joiner
  0x115f, // Hangul Choseong Filler
  0x1160, // Hangul Jungseong Filler
  0x17b4, // Khmer Vowel Inherent AQ
  0x17b5, // Khmer Vowel Inherent AA
  0x180e, // Mongolian Vowel Separator
  0x2800, // Braille Pattern Blank
  0x3164, // Hangul Filler
  0xffa0, // Halfwidth Hangul Filler
  0xff0f, // Fullwidth Solidus (／)
  0xff3c, // Fullwidth Reverse Solidus (＼)
  0x2215, // Division Slash
  0x29f5, // Reverse Solidus Operator
  0x29f8, // Big Solidus
  0x29f9, // Big Reverse Solidus
  0xfe68, // Small Reverse Solidus
])

function isSafeUnicodePathChar(ch: string): boolean {
  const cp = ch.codePointAt(0)
  if (cp === undefined) return false
  if (cp < 0x80) {
    return (
      (cp >= 0x30 && cp <= 0x39) || // 0-9
      (cp >= 0x41 && cp <= 0x5a) || // A-Z
      (cp >= 0x61 && cp <= 0x7a) || // a-z
      cp === 0x2e || // .
      cp === 0x5f || // _
      cp === 0x2d || // -
      cp === 0x2f // /
    )
  }
  if (cp <= 0x9f) return false
  if ((cp >= 0xfe00 && cp <= 0xfe0f) || (cp >= 0xe0100 && cp <= 0xe01ef)) return false
  if (FORBIDDEN_INVISIBLE_OR_SLASH_CODEPOINTS.has(cp)) return false
  if (UNICODE_CTRL_OR_FMT_RE.test(ch) || UNICODE_SEP_OR_SPACE_RE.test(ch)) return false
  return true
}

/**
 * Safe Unicode absolute binary path predicate isomorphic to `crates/hex-core/src/cli_interop.rs` (INV-V47-TAIL-08):
 * allows `/` + ASCII `[A-Za-z0-9._/-]` + printable non-whitespace non-ASCII chars (e.g. `/tmp/山泉/适配器`),
 * strictly rejecting relative paths, `..`/`.` segments, `//`, trailing `/`, whitespace, shell metachars,
 * controls/NUL, BiDi/zero-width/invisible fillers, and fullwidth slashes `／`/`＼`.
 */
export function isSafeCliAdapterBinPath(binPath: string): boolean {
  if (!binPath || binPath.length < 2 || binPath.length > 512) return false
  if (!binPath.startsWith('/') || binPath.endsWith('/') || binPath.includes('//')) return false
  for (const ch of binPath) {
    if (!isSafeUnicodePathChar(ch)) return false
  }
  const segments = binPath.slice(1).split('/')
  if (segments.some((seg) => seg === '' || seg === '.' || seg === '..')) return false
  return true
}

const FORBIDDEN_DIR_FLAGS = new Set([
  '',
  '--cd',
  '--cwd',
  '--chdir',
  '--directory',
  '--workdir',
  '--work-dir',
  '--working-dir',
  '--working-directory',
  '--project-dir',
  '--project-directory',
  '--workspace',
  '--root',
])

export type CliManifestValidationField =
  | 'manifest_id'
  | 'display_name'
  | 'bin_path'
  | 'bin_sha256'
  | 'new_args'
  | 'resume_args'
  | 'env_allowlist'
  | 'session_id_regex'
  | 'transcript_glob'
  | 'payload'

export interface CliManifestValidationError {
  field: CliManifestValidationField
  code: string
}

function hasControlChar(raw: string): boolean {
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function isValidCliArgAtom(atom: string): boolean {
  if (atom.length === 0) return false
  if (atom.startsWith('-') && !atom.startsWith('--') && atom.includes('C')) return false
  const stripped = atom.replace(/\.+$/, '')
  if (FORBIDDEN_DIR_FLAGS.has(stripped)) return false
  return LITERAL_ATOM_RE.test(atom)
}

function isValidCliArg(arg: string): boolean {
  if (arg.length === 0 || arg.length > 256 || hasControlChar(arg)) return false
  if (containsPlaintextCredential(arg)) return false
  return arg.split('=').every(isValidCliArgAtom)
}

/**
 * Matches `crates/hex-core/src/cli_interop.rs::session_class`:
 * anchored nonempty identifier classes only (`^[...]+$`), preventing ReDoS/escapes/backreferences.
 */
export function isSafeTier0SessionIdRegex(pattern: string): boolean {
  if (!pattern.startsWith('^[') || !pattern.endsWith(']+$') || pattern.length > 256) {
    return false
  }
  const inner = pattern.slice(2, -3)
  let rest = inner
  while (true) {
    if (rest.startsWith('A-Z')) rest = rest.slice(3)
    else if (rest.startsWith('a-z')) rest = rest.slice(3)
    else if (rest.startsWith('0-9')) rest = rest.slice(3)
    else break
  }
  return rest !== inner && (rest === '' || rest === '_' || rest === '-' || rest === '_-')
}

/**
 * Fail-closed client-side validator aligned with `crates/hex-core/src/cli_interop.rs`
 * and `crates/hex-desktop/src/bridge/validation.rs`.
 */
export function validateCliAdapterManifestDraft(
  manifest: CliAdapterManifest,
): CliManifestValidationError | null {
  if (!MANIFEST_ID_RE.test(manifest.manifest_id) || containsPlaintextCredential(manifest.manifest_id)) {
    return { field: 'manifest_id', code: 'invalid_manifest_id' }
  }
  const displayName = manifest.display_name.trim()
  if (!displayName || displayName.length > 128 || hasControlChar(manifest.display_name) || containsPlaintextCredential(displayName)) {
    return { field: 'display_name', code: 'invalid_display_name' }
  }
  const binPath = manifest.bin_path
  if (!isSafeCliAdapterBinPath(binPath) || containsPlaintextCredential(binPath)) {
    return { field: 'bin_path', code: 'invalid_bin_path' }
  }
  if (manifest.bin_sha256 != null && manifest.bin_sha256 !== '' && !isValidSha256Hex(manifest.bin_sha256)) {
    return { field: 'bin_sha256', code: 'invalid_bin_sha256' }
  }
  const newArgs = manifest.new_args ?? []
  if (newArgs.length > MAX_CLI_MANIFEST_ARGS || !newArgs.every(isValidCliArg)) {
    return { field: 'new_args', code: 'invalid_new_args' }
  }
  const resumeArgs = manifest.resume_args ?? []
  if (resumeArgs.length > MAX_CLI_MANIFEST_ARGS) {
    return { field: 'resume_args', code: 'invalid_resume_args' }
  }
  let slotCount = 0
  for (const arg of resumeArgs) {
    if (arg === '{session_id}') {
      slotCount += 1
    } else if (!isValidCliArg(arg)) {
      return { field: 'resume_args', code: 'invalid_resume_args' }
    }
  }
  if (resumeArgs.length > 0 && slotCount !== 1) {
    return { field: 'resume_args', code: 'resume_args_require_session_slot' }
  }
  const envAllowlist = manifest.env_allowlist ?? []
  if (
    envAllowlist.length > MAX_CLI_MANIFEST_ENV_KEYS ||
    !envAllowlist.every((k) => ALLOWED_TIER0_ENV_SET.has(k))
  ) {
    return { field: 'env_allowlist', code: 'invalid_env_allowlist' }
  }
  if (
    manifest.session_id_regex != null &&
    manifest.session_id_regex !== '' &&
    !isSafeTier0SessionIdRegex(manifest.session_id_regex)
  ) {
    return { field: 'session_id_regex', code: 'invalid_session_id_regex' }
  }
  if (manifest.transcript_glob != null && manifest.transcript_glob !== '') {
    const glob = manifest.transcript_glob
    if (
      glob.length > 256 ||
      glob.startsWith('/') ||
      glob.endsWith('/') ||
      glob.includes('\\') ||
      hasControlChar(glob) ||
      !TRANSCRIPT_GLOB_RE.test(glob) ||
      glob.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
      containsPlaintextCredential(glob)
    ) {
      return { field: 'transcript_glob', code: 'invalid_transcript_glob' }
    }
  }
  if (JSON.stringify(manifest).length > MAX_CLI_MANIFEST_JSON_BYTES) {
    return { field: 'payload', code: 'payload_too_large' }
  }
  return null
}

export type CliLeaseDisplayPhase = CliInteropLeaseState | 'error'

export interface EnginesD61Slice {
  connectionSupervisorState: ConnectionSupervisorState
  connectionRecoverySummary: ConnectionRecoverySummary | null

  cliLeaseBySession: Record<SessionId, CliInteropLeaseView | null>
  cliLeasePhaseBySession: Record<SessionId, CliLeaseDisplayPhase>
  cliLeaseLoadingBySession: Record<SessionId, boolean>
  cliLeaseBusyBySession: Record<SessionId, boolean>
  cliLeaseErrorBySession: Record<SessionId, ProtocolError | null>
  claudeEpochRecommendationBySession: Record<SessionId, CliInteropReconcileSummary | null>

  cliAdapterManifests: CliAdapterManifest[]
  cliAdapterManifestsLoaded: boolean
  cliAdapterManifestsLoading: boolean
  cliAdapterManifestsError: ProtocolError | null
  cliAdapterManifestBusyById: Record<string, boolean>

  setConnectionSupervisorState: (state: ConnectionSupervisorState) => void
  recordConnectionRecoverySummary: (summary: ConnectionRecoverySummary) => void
  recordResyncRecoverySummary: (notice: ResyncNotice) => void
  dismissConnectionRecoverySummary: () => void

  refreshCliInteropLease: (sessionId: SessionId) => Promise<CliInteropLeaseView | null>
  switchSessionToCliPty: (
    sessionId: SessionId,
    botId: BotId,
    opts?: { manifestId?: string | null; cols?: number | null; rows?: number | null },
  ) => Promise<CliInteropLeaseView | null>
  reconcileSessionCliPtyExit: (
    sessionId: SessionId,
    leaseId?: UuidV7 | null,
    exitCode?: number | null,
  ) => Promise<CliInteropReconcileSummary | null>
  triggerClaudeDriftNewEpoch: (sessionId: SessionId, botId?: BotId | null) => Promise<boolean>
  dismissClaudeEpochRecommendation: (sessionId: SessionId) => void
  clearCliLeaseError: (sessionId: SessionId) => void

  refreshCliAdapterManifests: () => Promise<CliAdapterManifest[]>
  upsertCliAdapterManifest: (manifest: CliAdapterManifest) => Promise<CliAdapterManifest | null>
  deleteCliAdapterManifest: (manifestId: string) => Promise<boolean>

  resetEnginesD61Transient: () => void
  resetEnginesD61State: () => void
}

const UUID_LIKE_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/** Resolves a backend ID to its human-readable `display_name`, never leaking raw UUIDs. */
export function resolveBackendDisplayName(
  backendId: string | null | undefined,
  backends: readonly Pick<AgentBackendStatus, 'backend_id' | 'display_name'>[],
  fallbackLabel?: string,
): string {
  const fallback = fallbackLabel ?? i18n.t('p2b.unknownEngine')
  const trimmed = backendId?.trim() ?? ''
  if (!trimmed) return fallback
  const matched = backends.find((b) => b.backend_id === trimmed)?.display_name?.trim()
  if (matched) return matched
  if (UUID_LIKE_RE.test(trimmed)) return fallback
  return trimmed
}

export interface EnginesD61SliceHost extends EnginesD61Slice {
  client: HexClient
  activeSessionId?: SessionId | null
  backends?: AgentBackendStatus[]
  pushToast: (t: { tone: 'info' | 'ok' | 'err'; text: string; code?: string }) => number
  setPtyDrawerOpen: (open: boolean) => void
  attachPtySession: (pty: PtySessionSummary, initialLabel?: string | null) => Promise<PtySessionSummary | null>
  probeAllBackends: () => Promise<unknown>
  refreshSessionSnapshot: (sessionId: SessionId) => Promise<unknown>
  rotateContextEpoch: (input: {
    sessionId: SessionId
    scope: EpochRotationScope
    inheritMode?: EpochInheritMode
    focusHint?: string | null
    triggerSource?: EpochTriggerSource
    carryOverPrompt?: string | null
  }) => Promise<Extract<CommandResponse, { op: 'context_epoch_rotated' }> | null>
}

export function createEnginesD61Slice<T extends EnginesD61SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): EnginesD61Slice {
  const querySeq = new Map<string, number>()
  const mutationSeq = new Map<string, number>()
  const leaseBusySessions = new Set<string>()
  const manifestBusyIds = new Set<string>()

  const bumpQuery = (key: string): number => {
    const next = (querySeq.get(key) ?? 0) + 1
    querySeq.set(key, next)
    return next
  }

  const isQueryFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && querySeq.get(key) === seq

  const bumpMutation = (key: string): number => {
    const next = (mutationSeq.get(key) ?? 0) + 1
    mutationSeq.set(key, next)
    bumpQuery(key)
    return next
  }

  const isMutationFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && mutationSeq.get(key) === seq

  const setLeaseBusy = (sessionId: SessionId, busy: boolean) => {
    if (busy) leaseBusySessions.add(sessionId)
    else leaseBusySessions.delete(sessionId)
    set((s) => {
      const next = { ...s.cliLeaseBusyBySession }
      if (busy) next[sessionId] = true
      else delete next[sessionId]
      return { cliLeaseBusyBySession: next } as Partial<T>
    })
  }

  const setManifestBusy = (manifestId: string, busy: boolean) => {
    if (busy) manifestBusyIds.add(manifestId)
    else manifestBusyIds.delete(manifestId)
    set((s) => {
      const next = { ...s.cliAdapterManifestBusyById }
      if (busy) next[manifestId] = true
      else delete next[manifestId]
      return { cliAdapterManifestBusyById: next } as Partial<T>
    })
  }

  return {
    connectionSupervisorState: INITIAL_CONNECTION_SUPERVISOR_STATE,
    connectionRecoverySummary: null,

    cliLeaseBySession: {},
    cliLeasePhaseBySession: {},
    cliLeaseLoadingBySession: {},
    cliLeaseBusyBySession: {},
    cliLeaseErrorBySession: {},
    claudeEpochRecommendationBySession: {},

    cliAdapterManifests: [],
    cliAdapterManifestsLoaded: false,
    cliAdapterManifestsLoading: false,
    cliAdapterManifestsError: null,
    cliAdapterManifestBusyById: {},

    setConnectionSupervisorState: (connectionSupervisorState) => {
      set({ connectionSupervisorState } as Partial<T>)
    },

    recordConnectionRecoverySummary: (connectionRecoverySummary) => {
      set({ connectionRecoverySummary } as Partial<T>)
    },

    recordResyncRecoverySummary: (notice) => {
      const epochChanged =
        notice.previousEpoch !== null &&
        notice.daemonInstanceEpoch !== null &&
        notice.previousEpoch !== notice.daemonInstanceEpoch
      if (!epochChanged && !notice.hadUnconfirmedWriteInFlight && notice.trigger !== 'system_wake') {
        return
      }
      const summary: ConnectionRecoverySummary = {
        trigger: notice.trigger,
        resumedFromLastSeq: Boolean(notice.resumedFromLastSeq),
        previousEpoch: notice.previousEpoch,
        daemonInstanceEpoch: notice.daemonInstanceEpoch,
        downtimeMs: notice.downtimeMs ?? 0,
        wakeEpoch: notice.wakeEpoch ?? null,
        hadUnconfirmedWriteInFlight: Boolean(notice.hadUnconfirmedWriteInFlight),
        unconfirmedWriteCount: notice.unconfirmedWriteCount ?? 0,
        recoveredAtMs: Date.now(),
      }
      set({ connectionRecoverySummary: summary } as Partial<T>)
    },

    dismissConnectionRecoverySummary: () => {
      set({ connectionRecoverySummary: null } as Partial<T>)
    },

    refreshCliInteropLease: async (sessionId) => {
      if (leaseBusySessions.has(sessionId)) {
        return get().cliLeaseBySession[sessionId] ?? null
      }
      const client = get().client
      const key = `lease:${sessionId}`
      const mutAtStart = mutationSeq.get(key) ?? 0
      const seq = bumpQuery(key)
      set((s) => ({
        cliLeaseLoadingBySession: { ...s.cliLeaseLoadingBySession, [sessionId]: true },
      }) as Partial<T>)
      try {
        const res = await client.query({ op: 'get_cli_interop_lease', session_id: sessionId })
        if (
          !isQueryFresh(key, seq, client) ||
          leaseBusySessions.has(sessionId) ||
          (mutationSeq.get(key) ?? 0) !== mutAtStart
        ) {
          return null
        }
        if (res.op !== 'cli_interop_lease_detail') {
          set((s) => {
            const nextLoading = { ...s.cliLeaseLoadingBySession }
            delete nextLoading[sessionId]
            return { cliLeaseLoadingBySession: nextLoading } as Partial<T>
          })
          return null
        }
        const lease = res.lease ?? null
        set((s) => {
          const nextLoading = { ...s.cliLeaseLoadingBySession }
          delete nextLoading[sessionId]
          return {
            cliLeaseBySession: { ...s.cliLeaseBySession, [sessionId]: lease },
            cliLeasePhaseBySession: {
              ...s.cliLeasePhaseBySession,
              [sessionId]: lease?.state ?? 'structured_active',
            },
            cliLeaseLoadingBySession: nextLoading,
            cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
          } as Partial<T>
        })
        return lease
      } catch (err) {
        if (
          !isQueryFresh(key, seq, client) ||
          leaseBusySessions.has(sessionId) ||
          (mutationSeq.get(key) ?? 0) !== mutAtStart
        ) {
          return null
        }
        const pe = normalizeProtocolError(err)
        set((s) => {
          const nextLoading = { ...s.cliLeaseLoadingBySession }
          delete nextLoading[sessionId]
          const curPhase = s.cliLeasePhaseBySession[sessionId]
          const isStrandedTransition =
            curPhase === 'quiescing_for_cli' || curPhase === 'reconciling_on_exit'
          return {
            cliLeaseLoadingBySession: nextLoading,
            ...(isStrandedTransition
              ? {
                  cliLeasePhaseBySession: {
                    ...s.cliLeasePhaseBySession,
                    [sessionId]: s.cliLeaseBySession[sessionId]?.state ?? 'structured_active',
                  },
                }
              : {}),
            cliLeaseErrorBySession: {
              ...s.cliLeaseErrorBySession,
              [sessionId]: pe.code === 'unsupported' ? null : pe,
            },
          } as Partial<T>
        })
        return null
      }
    },

    switchSessionToCliPty: async (sessionId, botId, opts) => {
      if (leaseBusySessions.has(sessionId)) return null
      const currentPhase = get().cliLeasePhaseBySession[sessionId] ?? get().cliLeaseBySession[sessionId]?.state
      if (
        currentPhase === 'quiescing_for_cli' ||
        currentPhase === 'cli_pty_owner' ||
        currentPhase === 'reconciling_on_exit'
      ) {
        return null
      }
      const client = get().client
      const key = `lease:${sessionId}`
      const seq = bumpMutation(key)
      setLeaseBusy(sessionId, true)
      set((s) => ({
        cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sessionId]: 'quiescing_for_cli' },
        cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
      }) as Partial<T>)
      try {
        const res = await client.command({
          op: 'switch_to_cli_pty',
          session_id: sessionId,
          bot_id: botId,
          manifest_id: opts?.manifestId ?? null,
          cols: opts?.cols ?? 100,
          rows: opts?.rows ?? 24,
        })
        if (!isMutationFresh(key, seq, client)) return null
        if (res.op !== 'cli_pty_switched') {
          set((s) => ({
            cliLeasePhaseBySession: {
              ...s.cliLeasePhaseBySession,
              [sessionId]: s.cliLeaseBySession[sessionId]?.state ?? 'structured_active',
            },
          }) as Partial<T>)
          return null
        }
        const lease = res.lease
        const cols = opts?.cols ?? 100
        const rows = opts?.rows ?? 24
        set((s) => ({
          cliLeaseBySession: { ...s.cliLeaseBySession, [sessionId]: lease },
          cliLeasePhaseBySession: {
            ...s.cliLeasePhaseBySession,
            [sessionId]: lease.state ?? 'cli_pty_owner',
          },
          cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
        }) as Partial<T>)
        if (lease.pty_session_id) {
          const resolvedBackendLabel = resolveBackendDisplayName(
            lease.backend_id,
            get().backends ?? [],
          )
          await get().attachPtySession(
            {
              pty_session_id: lease.pty_session_id,
              session_id: sessionId,
              title: resolvedBackendLabel,
              state: 'running',
              dimensions: { cols, rows },
              started_at_ms: lease.started_at_ms,
            },
            resolvedBackendLabel,
          )
        } else {
          get().setPtyDrawerOpen(true)
        }
        return lease
      } catch (err) {
        if (isMutationFresh(key, seq, client)) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sessionId]: 'error' },
            cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: pe },
          }) as Partial<T>)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        setLeaseBusy(sessionId, false)
      }
    },

    reconcileSessionCliPtyExit: async (sessionId, leaseId, exitCode = null) => {
      if (leaseBusySessions.has(sessionId)) return null
      const activeLease = get().cliLeaseBySession[sessionId]
      const targetLeaseId = leaseId ?? activeLease?.lease_id ?? null
      if (!targetLeaseId) return null

      const client = get().client
      const key = `lease:${sessionId}`
      const seq = bumpMutation(key)
      setLeaseBusy(sessionId, true)
      set((s) => ({
        cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sessionId]: 'reconciling_on_exit' },
        cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
      }) as Partial<T>)
      try {
        const res = await client.command({
          op: 'reconcile_cli_pty_exit',
          session_id: sessionId,
          lease_id: targetLeaseId,
          exit_code: exitCode,
        })
        if (!isMutationFresh(key, seq, client)) return null
        if (res.op !== 'cli_pty_exit_reconciled') {
          set((s) => ({
            cliLeasePhaseBySession: {
              ...s.cliLeasePhaseBySession,
              [sessionId]: s.cliLeaseBySession[sessionId]?.state ?? 'structured_active',
            },
          }) as Partial<T>)
          return null
        }
        const { lease, summary } = res
        set((s) => ({
          cliLeaseBySession: { ...s.cliLeaseBySession, [sessionId]: lease },
          cliLeasePhaseBySession: {
            ...s.cliLeasePhaseBySession,
            [sessionId]: lease.state ?? 'structured_active',
          },
          cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
          claudeEpochRecommendationBySession: summary.claude_context_epoch_recommended
            ? { ...s.claudeEpochRecommendationBySession, [sessionId]: summary }
            : s.claudeEpochRecommendationBySession,
        }) as Partial<T>)

        const isAuthOrConfigOnly =
          Boolean(summary.auth_or_config_only) && (summary.new_turns_detected ?? 0) === 0
        if (isAuthOrConfigOnly) {
          void get().probeAllBackends()
        } else {
          await get().refreshSessionSnapshot(sessionId)
        }
        return summary
      } catch (err) {
        if (isMutationFresh(key, seq, client)) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sessionId]: 'error' },
            cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: pe },
          }) as Partial<T>)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        setLeaseBusy(sessionId, false)
      }
    },

    triggerClaudeDriftNewEpoch: async (sessionId, botId) => {
      const scope: EpochRotationScope = botId
        ? { kind: 'single_bot', bot_id: botId }
        : { kind: 'whole_room' }
      const rotated = await get().rotateContextEpoch({
        sessionId,
        scope,
        inheritMode: 'handoff_capsule',
        focusHint: i18n.t('cliInterop.claudeEpochRotateHint'),
        triggerSource: 'manual_ui',
      })
      if (rotated) {
        set((s) => {
          const next = { ...s.claudeEpochRecommendationBySession }
          delete next[sessionId]
          return { claudeEpochRecommendationBySession: next } as Partial<T>
        })
        return true
      }
      return false
    },

    dismissClaudeEpochRecommendation: (sessionId) => {
      set((s) => {
        const next = { ...s.claudeEpochRecommendationBySession }
        delete next[sessionId]
        return { claudeEpochRecommendationBySession: next } as Partial<T>
      })
    },

    clearCliLeaseError: (sessionId) => {
      set((s) => ({
        cliLeaseErrorBySession: { ...s.cliLeaseErrorBySession, [sessionId]: null },
        cliLeasePhaseBySession: {
          ...s.cliLeasePhaseBySession,
          [sessionId]: s.cliLeaseBySession[sessionId]?.state ?? 'structured_active',
        },
      }) as Partial<T>)
    },

    refreshCliAdapterManifests: async () => {
      const client = get().client
      const key = 'manifests:list'
      const seq = bumpQuery(key)
      set({ cliAdapterManifestsLoading: true, cliAdapterManifestsError: null } as Partial<T>)
      try {
        const res = await client.query({ op: 'list_cli_adapter_manifests' })
        if (!isQueryFresh(key, seq, client)) return get().cliAdapterManifests
        if (res.op !== 'cli_adapter_manifest_list') {
          set({ cliAdapterManifestsLoading: false } as Partial<T>)
          return get().cliAdapterManifests
        }
        set({
          cliAdapterManifests: res.manifests,
          cliAdapterManifestsLoaded: true,
          cliAdapterManifestsLoading: false,
          cliAdapterManifestsError: null,
        } as Partial<T>)
        return res.manifests
      } catch (err) {
        if (!isQueryFresh(key, seq, client)) return get().cliAdapterManifests
        const pe = normalizeProtocolError(err)
        set({
          cliAdapterManifestsLoading: false,
          cliAdapterManifestsError: pe.code === 'unsupported' ? null : pe,
          cliAdapterManifestsLoaded: true,
        } as Partial<T>)
        return get().cliAdapterManifests
      }
    },

    upsertCliAdapterManifest: async (manifest) => {
      const validationErr = validateCliAdapterManifestDraft(manifest)
      if (validationErr) {
        const pe: ProtocolError = {
          code: 'validation_failed',
          message: i18n.t(`tier0Manifest.errors.${validationErr.code}`),
          retryable: false,
          recovery_action: { kind: 'none' },
        }
        set({ cliAdapterManifestsError: pe } as Partial<T>)
        return null
      }
      if (manifestBusyIds.has(manifest.manifest_id)) return null
      const client = get().client
      setManifestBusy(manifest.manifest_id, true)
      set({ cliAdapterManifestsError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'upsert_cli_adapter_manifest',
          manifest,
          host_approval_receipt_id: null,
        })
        if (get().client !== client) return null
        if (res.op !== 'cli_adapter_manifest_saved') return null
        const saved = res.manifest
        set((s) => {
          const exists = s.cliAdapterManifests.some((m) => m.manifest_id === saved.manifest_id)
          const next = exists
            ? s.cliAdapterManifests.map((m) => (m.manifest_id === saved.manifest_id ? saved : m))
            : [...s.cliAdapterManifests, saved]
          return {
            cliAdapterManifests: next,
            cliAdapterManifestsLoaded: true,
            cliAdapterManifestsError: null,
          } as Partial<T>
        })
        get().pushToast({ tone: 'ok', text: i18n.t('tier0Manifest.savedToast', { name: saved.display_name }) })
        return saved
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ cliAdapterManifestsError: pe } as Partial<T>)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        setManifestBusy(manifest.manifest_id, false)
      }
    },

    deleteCliAdapterManifest: async (manifestId) => {
      if (manifestBusyIds.has(manifestId)) return false
      const client = get().client
      setManifestBusy(manifestId, true)
      set({ cliAdapterManifestsError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'delete_cli_adapter_manifest',
          manifest_id: manifestId,
        })
        if (get().client !== client) return false
        if (res.op !== 'cli_adapter_manifest_deleted') return false
        set((s) => ({
          cliAdapterManifests: s.cliAdapterManifests.filter((m) => m.manifest_id !== manifestId),
          cliAdapterManifestsError: null,
        }) as Partial<T>)
        get().pushToast({ tone: 'ok', text: i18n.t('tier0Manifest.deletedToast') })
        return true
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ cliAdapterManifestsError: pe } as Partial<T>)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return false
      } finally {
        setManifestBusy(manifestId, false)
      }
    },

    resetEnginesD61Transient: () => {
      // Clear ONLY query sequences on resync; NEVER clear `mutationSeq` or active
      // `leaseBusySessions` so in-flight `CliPtyExitReconciled` / `CliPtySwitched` acks survive resync.
      querySeq.clear()
      manifestBusyIds.clear()
      const preservedBusy: Record<SessionId, boolean> = {}
      for (const sid of leaseBusySessions) {
        preservedBusy[sid] = true
      }
      set({
        cliLeaseLoadingBySession: {},
        cliLeaseBusyBySession: preservedBusy,
        cliLeaseErrorBySession: {},
        cliAdapterManifestsLoading: false,
        cliAdapterManifestsError: null,
        cliAdapterManifestBusyById: {},
      } as Partial<T>)

      const st = get()
      const toRefresh = new Set<SessionId>()
      if (st.activeSessionId && !leaseBusySessions.has(st.activeSessionId)) {
        toRefresh.add(st.activeSessionId)
      }
      for (const [sid, lease] of Object.entries(st.cliLeaseBySession)) {
        if (lease && lease.state !== 'structured_active' && !leaseBusySessions.has(sid)) {
          toRefresh.add(sid)
        }
      }
      for (const [sid, phase] of Object.entries(st.cliLeasePhaseBySession)) {
        if (phase && phase !== 'structured_active' && !leaseBusySessions.has(sid)) {
          toRefresh.add(sid)
        }
      }
      for (const sid of toRefresh) {
        void st.refreshCliInteropLease(sid)
      }
    },

    resetEnginesD61State: () => {
      querySeq.clear()
      mutationSeq.clear()
      leaseBusySessions.clear()
      manifestBusyIds.clear()
      const patch: Partial<EnginesD61Slice> = {
        connectionSupervisorState: INITIAL_CONNECTION_SUPERVISOR_STATE,
        connectionRecoverySummary: null,
        cliLeaseBySession: {},
        cliLeasePhaseBySession: {},
        cliLeaseLoadingBySession: {},
        cliLeaseBusyBySession: {},
        cliLeaseErrorBySession: {},
        claudeEpochRecommendationBySession: {},
        cliAdapterManifests: [],
        cliAdapterManifestsLoaded: false,
        cliAdapterManifestsLoading: false,
        cliAdapterManifestsError: null,
        cliAdapterManifestBusyById: {},
      }
      set(patch as Partial<T>)
    },
  }
}
