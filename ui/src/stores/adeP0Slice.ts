// ADE-CORE-P0 Wave C2 workflow slice (<= 580L):
// - P0-3 Managed background processes & loopback ports (INV-ADE-09, INV-ADE-10)
// - P0-6 Plan Mode review with atomic permission transition & version monotonicity (INV-ADE-02, INV-ADE-24)
// - P0-5 Safe workspace-relative stack-frame path validation for BrowserDiagnosticsPanel (INV-ADE-14, INV-ADE-15)
import {
  MAX_MANAGED_PROCESSES_PER_SESSION,
  MAX_MANAGED_PROCESS_LOG_READ_BYTES,
  MAX_MANAGED_PROCESS_LOG_RING_BYTES,
  type BrowserDiagnosticsSnapshot,
  type BrowserNetworkEntry,
  type CanonicalSessionSnapshot,
  type ManagedPortSummary,
  type ManagedProcessId,
  type ManagedProcessSummary,
  type ProposedPlanCard,
  type ProposedPlanId,
  type ProtocolError,
  type SafeU64,
  type SessionId,
  type SessionPermissionMode,
  type SessionSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, type HexClient } from '@/transport'
import { upsertSnapshotWithLru } from './streamDeltaCoalescer'

export interface ManagedProcessLogState {
  text: string; cursor: SafeU64; droppedBytes: SafeU64; cursorExpired: boolean
  loading: boolean; error: string | null; eof: boolean
}

export interface ReviewProposedPlanOptions {
  demoApproved?: boolean
}

export interface AdeP0Slice {
  managedProcSessionId: SessionId | null
  managedProcesses: ManagedProcessSummary[]
  managedPorts: ManagedPortSummary[]
  managedProcMaxPerSession: number
  managedProcLoading: boolean
  managedProcError: string | null
  managedProcStoppingById: Record<ManagedProcessId, boolean>
  managedProcLogsById: Record<ManagedProcessId, ManagedProcessLogState>
  planReviewPendingById: Record<ProposedPlanId, boolean>
  planReviewErrorById: Record<ProposedPlanId, string | null>
  planVersionById: Record<ProposedPlanId, number>

  onManagedProcSessionChanged: (nextSessionId: SessionId | null) => void
  refreshManagedProcesses: (sessionId: SessionId, opts?: { silent?: boolean; includePorts?: boolean }) => Promise<void>
  readManagedProcessLog: (sessionId: SessionId, procId: ManagedProcessId, opts?: { reset?: boolean }) => Promise<ManagedProcessLogState | null>
  stopManagedProcess: (sessionId: SessionId, procId: ManagedProcessId) => Promise<boolean>
  reviewProposedPlan: (
    sessionId: SessionId, planId: ProposedPlanId, approved: boolean,
    revisionNote?: string | null, transitionToMode?: SessionPermissionMode | null, options?: ReviewProposedPlanOptions,
  ) => Promise<boolean>
  clearPlanReviewError: (planId: ProposedPlanId) => void
  resetAdeP0Transient: () => void
}

export interface AdeP0HostState extends AdeP0Slice {
  client: HexClient
  activeSessionId: SessionId | null
  sessions: SessionSummary[]
  snapshots: Record<SessionId, CanonicalSessionSnapshot>
  permissionModeBySession: Record<string, SessionPermissionMode>
}

const LOOPBACK_HOSTS = new Set(['localhost', '127.0.0.1', '::1', '[::1]'])
const VIRTUAL_BUNDLER_PREFIXES = ['@vite/', '@fs/', '@id/', 'node_modules/']
const ENCODED_TRAVERSAL_RE = /%(?:2e|2f|5c|00)/i

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

/**
 * Fail-closed validator for managed Dev Server preview URLs (`P0-3`, `INV-ADE-16`).
 * Accepts ONLY `http(s)://localhost:<port>`, `http(s)://127.0.0.1:<port>`, or `http(s)://[::1]:<port>`
 * with zero userinfo, valid port `1..=65535`, and zero control/whitespace characters.
 */
export function validateLoopbackPreviewUrl(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 2048 || /\s/.test(trimmed) || hasControlChars(trimmed)) {
    return null
  }
  let parsed: URL
  try {
    parsed = new URL(trimmed)
  } catch {
    return null
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
  if (parsed.username !== '' || parsed.password !== '') return null
  const host = parsed.hostname.toLowerCase()
  if (!LOOPBACK_HOSTS.has(host)) return null
  if (!parsed.port) return null
  const port = Number(parsed.port)
  if (!Number.isInteger(port) || port < 1 || port > 65_535) return null
  return parsed.href
}

/** Builds a validated loopback URL from a host + port pair (fail-closed returns null if invalid). */
export function buildLoopbackPreviewUrl(host: string, port: number, protocol = 'http'): string | null {
  if (!Number.isInteger(port) || port < 1 || port > 65_535) return null
  const normalizedHost = host.trim().toLowerCase()
  if (!LOOPBACK_HOSTS.has(normalizedHost)) return null
  const safeProto = protocol.toLowerCase() === 'https' ? 'https' : protocol.toLowerCase() === 'http' ? 'http' : null
  if (!safeProto) return null
  const hostBracketed = normalizedHost === '::1' ? '[::1]' : normalizedHost
  return validateLoopbackPreviewUrl(`${safeProto}://${hostBracketed}:${port}/`)
}

/**
 * Fail-closed workspace-relative path validator for clickable exception stack frames (`P0-5`).
 * Rejects `..`, leading `/`, `file://`, URL schemes, NUL/control bytes, backslashes, and Windows drive letters.
 */
export function validateSafeWorkspaceFramePath(rawPath: string): string | null {
  const trimmed = rawPath.trim()
  if (!trimmed || trimmed.length > 512) return null
  if (trimmed.includes('\0') || hasControlChars(trimmed)) return null
  if (trimmed.startsWith('/') || trimmed.endsWith('/') || trimmed.includes('\\')) return null
  if (trimmed.includes('://') || /^file:/i.test(trimmed) || /^[A-Za-z]:/.test(trimmed)) return null
  if (trimmed.includes('?') || trimmed.includes('#') || trimmed.includes(':')) return null
  const segments = trimmed.split('/')
  if (segments.some((seg) => seg.length === 0 || seg === '.' || seg === '..')) return null
  if (!segments[segments.length - 1].includes('.')) return null
  return trimmed
}

/**
 * Fail-closed resolver for `Runtime.exceptionThrown` stack-frame locations (`P0-5`, `INV-ADE-14`).
 * Accepts pure workspace-relative paths OR loopback HTTP(S) dev-server URLs (`localhost`/`127.0.0.1`/`[::1]`)
 * with valid port, no credentials, no percent-encoded traversal/separators, and no virtual bundler prefixes.
 */
export function resolveSafeExceptionFramePath(rawFile: string): string | null {
  const trimmed = rawFile.trim()
  if (!trimmed || trimmed.length > 1024 || trimmed.includes('\0') || hasControlChars(trimmed)) return null
  if (/^https?:\/\//i.test(trimmed)) {
    if (ENCODED_TRAVERSAL_RE.test(trimmed)) return null
    const afterScheme = trimmed.slice(trimmed.indexOf('://') + 3)
    const rawPathPart = afterScheme.split(/[?#]/)[0]
    const slashIdx = rawPathPart.indexOf('/')
    if (slashIdx === -1) return null
    const rawPathname = rawPathPart.slice(slashIdx + 1)
    if (rawPathname.includes('\\') || rawPathname.split('/').some((seg) => seg === '.' || seg === '..')) return null
    let parsed: URL
    try { parsed = new URL(trimmed) } catch { return null }
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
    if (parsed.username !== '' || parsed.password !== '') return null
    if (!LOOPBACK_HOSTS.has(parsed.hostname.toLowerCase()) || !parsed.port) return null
    const port = Number(parsed.port)
    if (!Number.isInteger(port) || port < 1 || port > 65_535) return null
    const stripped = parsed.pathname.replace(/^\/+/, '')
    if (!stripped || VIRTUAL_BUNDLER_PREFIXES.some((prefix) => stripped.startsWith(prefix))) return null
    return validateSafeWorkspaceFramePath(stripped)
  }
  return validateSafeWorkspaceFramePath(trimmed)
}

export function countBrowserDiagnosticIssues(diagnostics: BrowserDiagnosticsSnapshot | null | undefined): number {
  if (!diagnostics) return 0
  let count = 0
  for (const c of diagnostics.console) {
    if (c.category === 'exception' || c.level === 'error' || c.level === 'warn' || c.level === 'warning') count += 1
  }
  for (const n of diagnostics.network) {
    if (Boolean(n.failed_error) || (n.status != null && n.status >= 400)) count += 1
  }
  return count
}

export function isNetworkErrorEntry(entry: BrowserNetworkEntry): boolean {
  return Boolean(entry.failed_error) || (entry.status != null && entry.status >= 400)
}

function clampLogRingText(text: string): string {
  if (text.length <= MAX_MANAGED_PROCESS_LOG_RING_BYTES) return text
  return text.slice(text.length - MAX_MANAGED_PROCESS_LOG_RING_BYTES)
}

function completedStepCount(plan: ProposedPlanCard): number {
  let n = 0
  for (const s of plan.steps) if (s.completed) n += 1
  return n
}

/** Monotonic plan-update predicate (`INV-ADE-24`): rejects lower timestamps and same-ms step regressions. */
export function shouldAcceptPlanUpdate(
  current: ProposedPlanCard | null | undefined,
  incoming: ProposedPlanCard,
  trackedVersion = 0,
): boolean {
  const currentVersion = Math.max(trackedVersion, current?.updated_at_ms ?? 0)
  if (incoming.updated_at_ms < currentVersion) return false
  if (incoming.updated_at_ms > currentVersion || !current) return true
  if (current.status !== 'pending' && incoming.status === 'pending') return false
  if (current.status === 'pending' && incoming.status !== 'pending') return true
  return completedStepCount(incoming) >= completedStepCount(current)
}

/** Pure monotonic plan-list reconciler for `load_session` snapshot write-backs (`INV-ADE-24`). */
export function reconcileSnapshotPlans(
  existingPlans: ProposedPlanCard[] | undefined,
  incomingPlans: ProposedPlanCard[] | undefined,
  trackedVersionById: Record<ProposedPlanId, number>,
): { plans: ProposedPlanCard[] | undefined; planVersionById: Record<ProposedPlanId, number> } {
  const existingMap = new Map<ProposedPlanId, ProposedPlanCard>()
  for (const p of existingPlans ?? []) existingMap.set(p.plan_id, p)
  const nextVersions: Record<ProposedPlanId, number> = { ...trackedVersionById }
  if (!incomingPlans) {
    if (!existingPlans || existingPlans.length === 0) return { plans: incomingPlans, planVersionById: trackedVersionById }
    for (const p of existingPlans) nextVersions[p.plan_id] = Math.max(nextVersions[p.plan_id] ?? 0, p.updated_at_ms)
    return { plans: existingPlans, planVersionById: nextVersions }
  }
  const seen = new Set<ProposedPlanId>()
  const merged: ProposedPlanCard[] = []
  for (const incoming of incomingPlans) {
    seen.add(incoming.plan_id)
    const current = existingMap.get(incoming.plan_id) ?? null
    const tracked = nextVersions[incoming.plan_id] ?? 0
    const chosen = shouldAcceptPlanUpdate(current, incoming, tracked) ? incoming : (current ?? incoming)
    merged.push(chosen)
    nextVersions[chosen.plan_id] = Math.max(tracked, chosen.updated_at_ms)
  }
  for (const p of existingPlans ?? []) {
    if (!seen.has(p.plan_id) && p.status !== 'pending') {
      merged.push(p)
      nextVersions[p.plan_id] = Math.max(nextVersions[p.plan_id] ?? 0, p.updated_at_ms)
    }
  }
  return { plans: merged, planVersionById: nextVersions }
}

function mergePlanMonotonically(
  existing: ProposedPlanCard[] | undefined,
  incoming: ProposedPlanCard,
  trackedVersion: number,
): { plans: ProposedPlanCard[]; applied: boolean; version: number } {
  const list = existing ?? []
  const idx = list.findIndex((p) => p.plan_id === incoming.plan_id)
  const current = idx >= 0 ? list[idx] : null
  const currentVersion = Math.max(trackedVersion, current?.updated_at_ms ?? 0)
  if (!shouldAcceptPlanUpdate(current, incoming, trackedVersion)) {
    return { plans: list, applied: false, version: currentVersion }
  }
  const nextPlans = idx >= 0 ? list.map((p, i) => (i === idx ? incoming : p)) : [...list, incoming]
  return { plans: nextPlans, applied: true, version: Math.max(currentVersion, incoming.updated_at_ms) }
}

export function createAdeP0Slice<T extends AdeP0HostState>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
  deps: { pushErrorToast: (error: ProtocolError) => number },
): AdeP0Slice {
  let procSessionGen = 0
  let fullRefreshSeq = 0
  let inFlightSilentKey: string | null = null
  let inFlightSilentPromise: Promise<void> | null = null
  let inFlightFullKey: string | null = null
  let inFlightFullPromise: Promise<void> | null = null
  const logSeqByProc = new Map<ManagedProcessId, number>()

  return {
    managedProcSessionId: null, managedProcesses: [], managedPorts: [],
    managedProcMaxPerSession: MAX_MANAGED_PROCESSES_PER_SESSION,
    managedProcLoading: false, managedProcError: null,
    managedProcStoppingById: {}, managedProcLogsById: {},
    planReviewPendingById: {}, planReviewErrorById: {}, planVersionById: {},

    onManagedProcSessionChanged: (nextSessionId) => {
      procSessionGen += 1
      fullRefreshSeq += 1
      inFlightSilentKey = null; inFlightSilentPromise = null
      inFlightFullKey = null; inFlightFullPromise = null
      logSeqByProc.clear()
      const cur = get()
      if (
        cur.managedProcSessionId === nextSessionId &&
        cur.managedProcesses.length === 0 && cur.managedPorts.length === 0 &&
        !cur.managedProcLoading && cur.managedProcError === null &&
        Object.keys(cur.managedProcStoppingById).length === 0 && Object.keys(cur.managedProcLogsById).length === 0
      ) return
      const patch: Partial<AdeP0Slice> = {
        managedProcSessionId: nextSessionId, managedProcesses: [], managedPorts: [],
        managedProcLoading: false, managedProcError: null, managedProcStoppingById: {}, managedProcLogsById: {},
      }
      set(patch as Partial<T>)
    },

    refreshManagedProcesses: async (sessionId, opts) => {
      if (!sessionId?.trim()) return
      const silent = Boolean(opts?.silent)
      const includePorts = opts?.includePorts ?? !silent
      const isFull = !silent || includePorts
      const client = get().client
      if (get().managedProcSessionId !== sessionId) get().onManagedProcSessionChanged(sessionId)
      const gen = procSessionGen
      const refreshKey = `${gen}:${sessionId}`
      if (!isFull) {
        if (inFlightSilentKey === refreshKey && inFlightSilentPromise) return inFlightSilentPromise
      } else {
        if (inFlightFullKey === refreshKey && inFlightFullPromise) return inFlightFullPromise
      }
      const capturedFullSeq = isFull ? ++fullRefreshSeq : fullRefreshSeq
      const isCurrent = () => gen === procSessionGen && get().client === client && get().activeSessionId === sessionId

      const run = (async () => {
        if (!silent) set({ managedProcLoading: true, managedProcError: null } as Partial<T>)
        try {
          const [procRes, portRes] = includePorts
            ? await Promise.all([
                client.query({ op: 'list_managed_processes', session_id: sessionId }),
                client.query({ op: 'list_managed_ports', session_id: sessionId }),
              ])
            : [await client.query({ op: 'list_managed_processes', session_id: sessionId }), null]
          if (!isCurrent() || fullRefreshSeq !== capturedFullSeq) return
          const processes = procRes.op === 'managed_process_list' ? procRes.processes.filter((p) => p.session_id === sessionId) : []
          const maxPerSession = procRes.op === 'managed_process_list' ? procRes.max_per_session : MAX_MANAGED_PROCESSES_PER_SESSION
          const cur = get()
          const ports = includePorts
            ? (portRes && portRes.op === 'managed_port_list' ? portRes.ports.filter((p) => p.session_id === sessionId) : [])
            : cur.managedPorts
          if (
            silent && cur.managedProcSessionId === sessionId &&
            processes.length === 0 && cur.managedProcesses.length === 0 &&
            ports.length === cur.managedPorts.length && cur.managedProcMaxPerSession === maxPerSession &&
            !cur.managedProcLoading && cur.managedProcError === null
          ) return
          set(
            silent
              ? ({ managedProcSessionId: sessionId, managedProcesses: processes, managedPorts: ports, managedProcMaxPerSession: maxPerSession } as Partial<T>)
              : ({ managedProcSessionId: sessionId, managedProcesses: processes, managedPorts: ports, managedProcMaxPerSession: maxPerSession, managedProcLoading: false, managedProcError: null } as Partial<T>),
          )
        } catch (err) {
          if (!isCurrent() || fullRefreshSeq !== capturedFullSeq) return
          if (silent) return
          set({ managedProcLoading: false, managedProcError: formatProtocolErrorMessage(normalizeProtocolError(err)) } as Partial<T>)
        } finally {
          if (!isFull && inFlightSilentKey === refreshKey) { inFlightSilentKey = null; inFlightSilentPromise = null }
          if (isFull && inFlightFullKey === refreshKey) { inFlightFullKey = null; inFlightFullPromise = null }
        }
      })()

      if (!isFull) { inFlightSilentKey = refreshKey; inFlightSilentPromise = run }
      else { inFlightFullKey = refreshKey; inFlightFullPromise = run }
      return run
    },

    readManagedProcessLog: async (sessionId, procId, opts) => {
      if (!sessionId?.trim() || !procId?.trim()) return null
      const client = get().client
      const gen = procSessionGen
      const isCurrent = () => gen === procSessionGen && get().client === client && get().activeSessionId === sessionId
      const prev = get().managedProcLogsById[procId]
      const reqCursor = opts?.reset ? 0 : (prev?.cursor ?? 0)
      const prevDropped = opts?.reset ? 0 : (prev?.droppedBytes ?? 0)
      const seq = (logSeqByProc.get(procId) ?? 0) + 1
      logSeqByProc.set(procId, seq)
      set((s) => ({
        managedProcLogsById: {
          ...s.managedProcLogsById,
          [procId]: {
            text: opts?.reset ? '' : (prev?.text ?? ''), cursor: reqCursor, droppedBytes: prevDropped,
            cursorExpired: opts?.reset ? false : (prev?.cursorExpired ?? false), loading: true, error: null, eof: prev?.eof ?? false,
          },
        },
      }) as Partial<T>)
      try {
        const res = await client.query({
          op: 'read_managed_process_log', session_id: sessionId, proc_id: procId,
          cursor: reqCursor, max_bytes: MAX_MANAGED_PROCESS_LOG_READ_BYTES,
        })
        if (!isCurrent() || logSeqByProc.get(procId) !== seq) return null
        if (res.op !== 'managed_process_log' || res.session_id !== sessionId || res.proc_id !== procId) return null
        const expired = res.dropped_bytes > 0 && (reqCursor < res.dropped_bytes || res.dropped_bytes > prevDropped)
        const baseText = opts?.reset || expired ? '' : (get().managedProcLogsById[procId]?.text ?? '')
        const nextEntry: ManagedProcessLogState = {
          text: clampLogRingText(`${baseText}${res.log_chunk}`), cursor: Math.max(reqCursor, res.next_cursor),
          droppedBytes: res.dropped_bytes,
          cursorExpired: expired || Boolean(!opts?.reset && prev?.cursorExpired && res.dropped_bytes > 0),
          loading: false, error: null, eof: res.eof,
        }
        set((s) => ({ managedProcLogsById: { ...s.managedProcLogsById, [procId]: nextEntry } }) as Partial<T>)
        return nextEntry
      } catch (err) {
        if (!isCurrent() || logSeqByProc.get(procId) !== seq) return null
        const failedEntry: ManagedProcessLogState = {
          text: prev?.text ?? '', cursor: reqCursor, droppedBytes: prevDropped,
          cursorExpired: prev?.cursorExpired ?? false, loading: false,
          error: formatProtocolErrorMessage(normalizeProtocolError(err)), eof: false,
        }
        set((s) => ({ managedProcLogsById: { ...s.managedProcLogsById, [procId]: failedEntry } }) as Partial<T>)
        return null
      }
    },

    stopManagedProcess: async (sessionId, procId) => {
      if (!sessionId?.trim() || !procId?.trim() || get().managedProcStoppingById[procId]) return false
      const proc = get().managedProcesses.find((p) => p.proc_id === procId && p.session_id === sessionId)
      // INV-ADE-09: Stop must be bound to session-owned proc_id + RunRef (never bare PID).
      if (!proc || !proc.run_ref_id?.trim()) return false
      const client = get().client
      const gen = procSessionGen
      const isCurrent = () => gen === procSessionGen && get().client === client && get().activeSessionId === sessionId
      const markTerminated = () =>
        set((s) => ({
          managedProcesses: s.managedProcesses.map((p) => (p.proc_id === procId ? { ...p, status: 'terminated', listening_ports: [] } : p)),
          managedPorts: s.managedPorts.filter((port) => port.proc_id !== procId),
        }) as Partial<T>)

      set((s) => ({ managedProcStoppingById: { ...s.managedProcStoppingById, [procId]: true }, managedProcError: null }) as Partial<T>)
      try {
        const res = await client.command({ op: 'stop_managed_process', session_id: sessionId, proc_id: procId })
        if (!isCurrent()) return false
        if (res.op === 'managed_process_stopped') { markTerminated(); return true }
        return false
      } catch (err) {
        if (!isCurrent()) return false
        const error = normalizeProtocolError(err)
        if (error.code === 'not_found') { markTerminated(); return true }
        set({ managedProcError: formatProtocolErrorMessage(error) } as Partial<T>)
        deps.pushErrorToast(error)
        return false
      } finally {
        if (get().client === client && gen === procSessionGen) {
          set((s) => { const next = { ...s.managedProcStoppingById }; delete next[procId]; return { managedProcStoppingById: next } as Partial<T> })
        }
      }
    },

    reviewProposedPlan: async (
      sessionId,
      planId,
      approved,
      revisionNote = null,
      transitionToMode = null,
      options,
    ) => {
      if (!sessionId?.trim() || !planId?.trim()) return false
      if (get().planReviewPendingById[planId]) return false

      const client = get().client
      const currentPlan = get().snapshots[sessionId]?.proposed_plans?.find((p) => p.plan_id === planId)
      const priorVersion = Math.max(
        get().planVersionById[planId] ?? 0,
        currentPlan?.updated_at_ms ?? 0,
      )
      const effectiveMode = approved ? (transitionToMode ?? null) : null

      // INV-ADE-02: Never permit silent FullAutonomy from plan review; require explicit human approval for escalation.
      if (effectiveMode === 'full_autonomy') {
        const msg = i18n.t('plan.fullAutonomyBlocked')
        set((s) => ({ planReviewErrorById: { ...s.planReviewErrorById, [planId]: msg } }) as Partial<T>)
        return false
      }

      const needsHostReceipt = approved && effectiveMode === 'workspace_auto'
      if (needsHostReceipt) {
        if (client.mode === 'tauri' && !client.nativeCommand) {
          const msg = i18n.t('plan.approvalRequiredError')
          set((s) => ({ planReviewErrorById: { ...s.planReviewErrorById, [planId]: msg } }) as Partial<T>)
          return false
        }
        if (client.mode === 'demo' && options?.demoApproved !== true) {
          const msg = i18n.t('plan.approvalRequiredError')
          set((s) => ({ planReviewErrorById: { ...s.planReviewErrorById, [planId]: msg } }) as Partial<T>)
          return false
        }
      }

      set((s) => ({
        planReviewPendingById: { ...s.planReviewPendingById, [planId]: true },
        planReviewErrorById: { ...s.planReviewErrorById, [planId]: null },
      }) as Partial<T>)

      try {
        const payload = {
          op: 'review_proposed_plan' as const,
          session_id: sessionId,
          plan_id: planId,
          approved,
          revision_note: revisionNote?.trim() ? revisionNote.trim() : null,
          ...(effectiveMode ? { transition_to_mode: effectiveMode } : {}),
          ...(needsHostReceipt ? { host_approval_receipt_id: null } : {}),
        }
        const res =
          needsHostReceipt && client.nativeCommand
            ? await client.nativeCommand(payload)
            : await client.command(payload)

        if (get().client !== client) return false
        if (res.op !== 'proposed_plan_reviewed') return false

        const reviewedPlan = res.plan
        if (reviewedPlan.session_id !== sessionId) return false
        const latestTracked = Math.max(
          priorVersion,
          get().planVersionById[planId] ?? 0,
        )
        if (reviewedPlan.updated_at_ms < latestTracked) {
          return false
        }

        set((s) => {
          const snap = s.snapshots[sessionId]
          const merged = mergePlanMonotonically(snap?.proposed_plans, reviewedPlan, latestTracked)
          const nextMode = approved && effectiveMode ? effectiveMode : undefined
          const nextSnap = snap
            ? {
                ...snap,
                proposed_plans: merged.plans,
                summary: nextMode ? { ...snap.summary, permission_mode: nextMode } : snap.summary,
              }
            : undefined
          return {
            planVersionById: { ...s.planVersionById, [planId]: merged.version },
            planReviewErrorById: { ...s.planReviewErrorById, [planId]: null },
            ...(nextSnap
              ? {
                  snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, nextSnap, [
                    s.activeSessionId,
                    sessionId,
                  ]),
                }
              : {}),
            ...(nextMode
              ? {
                  sessions: s.sessions.map((sess) =>
                    sess.session_id === sessionId ? { ...sess, permission_mode: nextMode } : sess,
                  ),
                  permissionModeBySession: { ...s.permissionModeBySession, [sessionId]: nextMode },
                }
              : {}),
          } as Partial<T>
        })
        return true
      } catch (err) {
        if (get().client !== client) return false
        const error = normalizeProtocolError(err)
        set((s) => ({
          planReviewErrorById: {
            ...s.planReviewErrorById,
            [planId]: formatProtocolErrorMessage(error),
          },
        }) as Partial<T>)
        deps.pushErrorToast(error)
        return false
      } finally {
        if (get().client === client) {
          set((s) => {
            const next = { ...s.planReviewPendingById }
            delete next[planId]
            return { planReviewPendingById: next } as Partial<T>
          })
        }
      }
    },

    clearPlanReviewError: (planId) =>
      set((s) => ({
        planReviewErrorById: { ...s.planReviewErrorById, [planId]: null },
      }) as Partial<T>),

    resetAdeP0Transient: () => {
      procSessionGen += 1
      fullRefreshSeq += 1
      inFlightSilentKey = null; inFlightSilentPromise = null
      inFlightFullKey = null; inFlightFullPromise = null
      logSeqByProc.clear()
      const patch: Partial<AdeP0Slice> = {
        managedProcSessionId: null, managedProcesses: [], managedPorts: [],
        managedProcMaxPerSession: MAX_MANAGED_PROCESSES_PER_SESSION,
        managedProcLoading: false, managedProcError: null, managedProcStoppingById: {}, managedProcLogsById: {},
        planReviewPendingById: {}, planReviewErrorById: {}, planVersionById: {},
      }
      set(patch as Partial<T>)
    },
  }
}
