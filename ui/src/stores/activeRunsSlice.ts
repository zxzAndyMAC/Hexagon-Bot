// Wave 3.4B Unified Active Runs Projection Slice (D42-2 / D40 anti-bloat).
// Single authoritative projection feeding ONLY the 3 existing UI surfaces:
// 1) SidebarSessionsList, 2) GroupTasksDrawer, 3) SidebarFooterDock + Keep Awake popovers.
// Zero 4th monitor panel, zero polling timers, zero idle wakeups when 0 runs are active.
import type {
  ActiveRunEntry,
  CanonicalSessionSnapshot,
  SafeU64,
  SessionId,
  WorkspaceScopeId,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import type { StreamSubscriptionHandle } from '@/transport'
import { findLastUserIndexInActiveEpoch } from './sessionEpochSlice'
import type { QueuePausedReason, W3Slice, W3SliceHost } from './w3Types'

export type ActiveRunsQueuePausedReason = QueuePausedReason | null

const NON_FATAL_SOFT_NOTICE_CODES: ReadonlySet<string> = new Set(['max_bot_hops_reached'])

export function hasUnresolvedTrailingFailure(
  snapshot: CanonicalSessionSnapshot | null | undefined,
): boolean {
  const entries = snapshot?.entries
  if (!entries || entries.length === 0) return false
  if (snapshot.truncated || snapshot.head_seq > entries[entries.length - 1].seq) return false
  const lastUserIdx = findLastUserIndexInActiveEpoch(entries)
  const trailing = lastUserIdx >= 0 ? entries.slice(lastUserIdx + 1) : entries.slice(-6)
  if (trailing.length === 0) return false
  let sawFailure = false
  for (const entry of trailing) {
    if (entry.kind.kind === 'assistant_message') {
      if (entry.kind.tool_receipts.some((r) => r.status === 'outcome_unknown')) {
        return true
      }
      sawFailure = false
    } else if (entry.kind.kind === 'system_notice') {
      if (entry.kind.code === 'unknown_side_effect_in_flight') return true
      if (entry.kind.severity === 'info') continue
      const code = entry.kind.code?.trim() ?? ''
      if (code.length > 0 && !NON_FATAL_SOFT_NOTICE_CODES.has(code)) {
        sawFailure = true
      }
    }
  }
  return sawFailure
}

export function canAutoDrainAfterSnapshot(params: {
  snapshot: CanonicalSessionSnapshot | null | undefined
  queuedCount: number
  pausedReason: ActiveRunsQueuePausedReason | undefined
  hasLiveTurns: boolean
  dispatchInFlight: boolean
  sessionErrorCode?: string | null
  waveHadFailure?: boolean
}): boolean {
  if (params.queuedCount <= 0) return false
  if (params.pausedReason != null) return false
  if (params.hasLiveTurns || params.dispatchInFlight) return false
  if (params.waveHadFailure) return false
  if (params.sessionErrorCode === 'unknown_side_effect_in_flight') return false
  const snap = params.snapshot
  if (!snap) return false
  if (snap.summary.is_running) return false
  if ((snap.active_turns?.length ?? 0) > 0) return false
  if (hasUnresolvedTrailingFailure(snap)) return false
  return true
}

export interface ActiveRunsSlice {
  activeRuns: ActiveRunEntry[]
  activeRunsSnapshotAtMs: SafeU64 | null

  refreshActiveRuns: () => Promise<ActiveRunEntry[]>
  applyActiveRunsChanged: (runs: ActiveRunEntry[], snapshotAtMs: SafeU64) => void
  subscribeActiveRuns: () => Promise<void>
  unsubscribeActiveRuns: () => Promise<void>
  jumpToActiveRun: (run: ActiveRunEntry) => Promise<void>
  stopActiveRun: (sessionId: SessionId) => Promise<boolean>
  resetActiveRunsTransient: () => Promise<void>
}

export function createActiveRunsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ActiveRunsSlice {
  let runsEpoch = 0
  let listSeq = 0
  let activeSub: StreamSubscriptionHandle | null = null
  let activeSubClient: unknown = null
  let lastKnownRunSessionIds = new Set<SessionId>()
  let lastKnownActiveTurnKeys = new Set<string>()
  let lastKnownWaitingApprovalTurnIds = new Set<string>()
  const pendingBackgroundDrainChecks = new Set<SessionId>()

  const getQueueExt = () =>
    get() as unknown as {
      queuePausedReasonBySession?: Record<SessionId, ActiveRunsQueuePausedReason>
      liveTurnsBySession?: Record<SessionId, Record<string, unknown>>
      sessionErrors?: Record<SessionId, { error?: { code?: string | null } } | null | undefined>
      reconcileSessionQueueAfterSnapshot?: (
        sessionId: SessionId,
        snapshot: CanonicalSessionSnapshot | null,
        opts?: { autoDrain?: boolean },
      ) => void
    }

  const scheduleBackgroundAutoDrainChecks = (
    prevRunIds: ReadonlySet<SessionId>,
    nextRuns: readonly ActiveRunEntry[],
  ) => {
    const state = get()
    const ext = getQueueExt()
    const nextRunIds = new Set(nextRuns.map((r) => r.session_id))
    const queuedMap = state.queuedMessagesBySession ?? {}
    const client = state.client
    const epoch = runsEpoch

    for (const [sid, list] of Object.entries(queuedMap)) {
      if (!list || list.length === 0) continue
      if (nextRunIds.has(sid)) continue
      if (pendingBackgroundDrainChecks.has(sid)) continue
      if (ext.queuePausedReasonBySession?.[sid] != null) continue
      if (state.isQueueDispatchInFlight(sid)) continue
      const isBackground = sid !== state.activeSessionId
      if (!isBackground) {
        const hasLive =
          Boolean(state.liveTurns[sid]) ||
          Object.keys(ext.liveTurnsBySession?.[sid] ?? {}).length > 0
        if (hasLive) continue
      }

      const wasRunning =
        prevRunIds.has(sid) ||
        Boolean(state.sessions.find((s) => s.session_id === sid)?.is_running) ||
        Boolean(state.snapshots[sid]?.summary.is_running)
      if (!wasRunning && !isBackground) continue

      pendingBackgroundDrainChecks.add(sid)
      void state
        .refreshSessionSnapshot(sid)
        .then((snap) => {
          if (get().client !== client || epoch !== runsEpoch) return
          const curExt = getQueueExt()
          if (curExt.reconcileSessionQueueAfterSnapshot) {
            curExt.reconcileSessionQueueAfterSnapshot(sid, snap, { autoDrain: true })
            return
          }
          const curState = get()
          if (
            canAutoDrainAfterSnapshot({
              snapshot: snap,
              queuedCount: curState.queuedMessagesBySession[sid]?.length ?? 0,
              pausedReason: curExt.queuePausedReasonBySession?.[sid] ?? null,
              hasLiveTurns: Boolean(curState.liveTurns[sid]),
              dispatchInFlight: curState.isQueueDispatchInFlight(sid),
              sessionErrorCode: curExt.sessionErrors?.[sid]?.error?.code ?? null,
            })
          ) {
            void curState.relayNextQueuedMessage(sid)
          }
        })
        .catch(() => {})
        .finally(() => {
          pendingBackgroundDrainChecks.delete(sid)
        })
    }
  }

  const detachSub = async () => {
    const sub = activeSub
    activeSub = null
    activeSubClient = null
    if (sub) {
      await sub.unsubscribe().catch(() => {})
    }
  }

  const commitActiveRuns = (runs: ActiveRunEntry[], snapshotAtMs: SafeU64): boolean => {
    const cur = get().activeRunsSnapshotAtMs
    if (cur !== null && snapshotAtMs < cur) return false
    const prevRunIds = new Set(lastKnownRunSessionIds)
    const prevActiveTurnKeys = new Set(lastKnownActiveTurnKeys)
    const prevWaitingTurnIds = new Set(lastKnownWaitingApprovalTurnIds)
    const nextRunIds = new Set(runs.map((r) => r.session_id))
    const nextActiveTurnKeys = new Set(runs.map((r) => `${r.session_id}:${r.turn_id}`))
    const nextWaitingTurnIds = new Set(
      runs.filter((r) => r.phase === 'waiting_approval').map((r) => `${r.session_id}:${r.turn_id}`),
    )
    lastKnownRunSessionIds = nextRunIds
    lastKnownActiveTurnKeys = nextActiveTurnKeys
    lastKnownWaitingApprovalTurnIds = nextWaitingTurnIds
    set((s) => {
      const ext = s as unknown as {
        liveTurnsBySession?: Record<SessionId, Record<string, unknown>>
        worktreesByScope?: Record<WorkspaceScopeId, WorktreeSummary[]>
      }
      const shouldResetRunning = (sid: SessionId): boolean =>
        !nextRunIds.has(sid) &&
        !s.isQueueDispatchInFlight(sid) &&
        (sid !== s.activeSessionId ||
          (!s.liveTurns[sid] && Object.keys(ext.liveTurnsBySession?.[sid] ?? {}).length === 0))

      let sessionsChanged = false
      const nextSessions = s.sessions.map((sess) => {
        if (sess.is_running && shouldResetRunning(sess.session_id)) {
          sessionsChanged = true
          prevRunIds.add(sess.session_id)
          return { ...sess, is_running: false }
        }
        return sess
      })

      let snapshotsChanged = false
      let nextSnapshots = s.snapshots
      for (const [sid, snap] of Object.entries(s.snapshots)) {
        if (!snap) continue
        const needsSummaryReset = snap.summary.is_running
        const needsTurnsReset = (snap.active_turns?.length ?? 0) > 0
        if ((needsSummaryReset || needsTurnsReset) && shouldResetRunning(sid)) {
          if (!snapshotsChanged) {
            nextSnapshots = { ...s.snapshots }
            snapshotsChanged = true
          }
          if (needsSummaryReset) prevRunIds.add(sid)
          nextSnapshots[sid] = {
            ...snap,
            summary: needsSummaryReset ? { ...snap.summary, is_running: false } : snap.summary,
            active_turns: needsTurnsReset ? [] : snap.active_turns,
          }
        }
      }

      // V411 §7 (INV-V411-SEC7-02, 07): Clear stale worktreesByScope.active_turn_count and
      // turn_start leases on non-busy scopes while strictly preserving destructive_git_blocked.
      const worktreesByScope = ext.worktreesByScope
      let worktreesChanged = false
      let nextWorktreesByScope = worktreesByScope
      if (worktreesByScope && Object.keys(worktreesByScope).length > 0) {
        const busyScopeIds = new Set<WorkspaceScopeId>()
        const sessionById = new Map(nextSessions.map((sess) => [sess.session_id, sess]))
        for (const run of runs) {
          const directScope = (run as ActiveRunEntry & { workspace_scope_id?: WorkspaceScopeId | null })
            .workspace_scope_id
          if (directScope) {
            busyScopeIds.add(directScope)
            continue
          }
          const ws = nextSnapshots[run.session_id]?.summary.workspace ?? sessionById.get(run.session_id)?.workspace
          if (ws && ws.kind !== 'unbound') busyScopeIds.add(ws.scope_id)
        }
        for (const sess of nextSessions) {
          if (!sess.is_running) continue
          const ws = nextSnapshots[sess.session_id]?.summary.workspace ?? sess.workspace
          if (ws.kind !== 'unbound') busyScopeIds.add(ws.scope_id)
        }
        for (const snap of Object.values(nextSnapshots)) {
          if (!snap) continue
          if (!snap.summary.is_running && (snap.active_turns?.length ?? 0) === 0) continue
          if (snap.summary.workspace.kind !== 'unbound') busyScopeIds.add(snap.summary.workspace.scope_id)
        }

        for (const [scopeId, list] of Object.entries(worktreesByScope)) {
          if (busyScopeIds.has(scopeId) || !list || list.length === 0) continue
          let scopeDirty = false
          const nextList = list.map((wt) => {
            const hasStaleTurnCount = (wt.active_turn_count ?? 0) > 0
            const hasTurnStartLease = wt.active_leases.some((l) => l.slot === 'turn_start')
            if (!hasStaleTurnCount && !hasTurnStartLease) return wt
            scopeDirty = true
            return {
              ...wt,
              active_turn_count: 0,
              active_leases: hasTurnStartLease
                ? wt.active_leases.filter((l) => l.slot !== 'turn_start')
                : wt.active_leases,
            }
          })
          if (scopeDirty) {
            if (!worktreesChanged) {
              nextWorktreesByScope = { ...worktreesByScope }
              worktreesChanged = true
            }
            nextWorktreesByScope![scopeId] = nextList
          }
        }
      }

      const patch: Partial<T> = {
        activeRuns: runs,
        activeRunsSnapshotAtMs: snapshotAtMs,
      } as Partial<T>
      if (sessionsChanged) {
        patch.sessions = nextSessions
      }
      if (snapshotsChanged) {
        patch.snapshots = nextSnapshots
      }
      if (worktreesChanged && nextWorktreesByScope) {
        ;(patch as unknown as { worktreesByScope: Record<WorkspaceScopeId, WorktreeSummary[]> }).worktreesByScope =
          nextWorktreesByScope
      }
      return patch
    })
    scheduleBackgroundAutoDrainChecks(prevRunIds, runs)
    // V412 §13A: Sync NeedsYou on waiting_approval edge transitions or when a cancelled/completed
    // run leaves activeRuns while a matching tool_approval still lingers in needsYouEntries (0 timers).
    let shouldRefreshNeedsYou = false
    for (const waitingKey of nextWaitingTurnIds) {
      if (!prevWaitingTurnIds.has(waitingKey)) {
        shouldRefreshNeedsYou = true
        break
      }
    }
    if (!shouldRefreshNeedsYou) {
      const entries = get().needsYouEntries ?? []
      for (const entry of entries) {
        if (entry.detail.kind !== 'tool_approval') continue
        const sid = entry.detail.session_id
        const tid = entry.detail.turn_id
        if (tid != null) {
          const key = `${sid}:${tid}`
          const leftWaiting = prevWaitingTurnIds.has(key) && !nextWaitingTurnIds.has(key)
          const leftActive = prevActiveTurnKeys.has(key) && !nextActiveTurnKeys.has(key)
          if (leftWaiting || leftActive) {
            shouldRefreshNeedsYou = true
            break
          }
        } else if (prevRunIds.has(sid) && !nextRunIds.has(sid)) {
          shouldRefreshNeedsYou = true
          break
        }
      }
    }
    if (shouldRefreshNeedsYou) {
      void get().refreshNeedsYou(null).catch(() => {})
    }
    return true
  }

  return {
    activeRuns: [],
    activeRunsSnapshotAtMs: null,

    refreshActiveRuns: async () => {
      const client = get().client
      const epoch = runsEpoch
      const seq = ++listSeq
      try {
        const res = await client.query({ op: 'list_active_runs' })
        if (get().client !== client || epoch !== runsEpoch || seq !== listSeq) return []
        if (res.op === 'active_run_list') {
          if (!commitActiveRuns(res.runs, res.snapshot_at_ms)) {
            return get().activeRuns
          }
          return res.runs
        }
        return get().activeRuns
      } catch {
        return get().activeRuns
      }
    },

    applyActiveRunsChanged: (runs, snapshotAtMs) => {
      commitActiveRuns(runs, snapshotAtMs)
    },

    subscribeActiveRuns: async () => {
      const client = get().client
      const epoch = runsEpoch
      if (activeSub && activeSubClient === client) return
      await detachSub()
      if (get().client !== client || epoch !== runsEpoch) return
      try {
        const sub = await client.subscribe(
          { kind: 'active_runs' },
          {
            onEvent: (payload) => {
              if (get().client !== client || epoch !== runsEpoch) return
              if (payload.channel === 'active_runs_changed') {
                get().applyActiveRunsChanged(payload.runs, payload.snapshot_at_ms)
              }
            },
          },
          { sinceSeq: null },
        )
        if (get().client !== client || epoch !== runsEpoch) {
          await sub.unsubscribe().catch(() => {})
          return
        }
        activeSub = sub
        activeSubClient = client
      } catch {
        // Ignore if transport does not expose active_runs stream in legacy mocks
      }
    },

    unsubscribeActiveRuns: async () => {
      await detachSub()
    },

    jumpToActiveRun: async (run) => {
      get().setActiveView('chat')
      await get().selectSession(run.session_id)
    },

    stopActiveRun: async (sessionId) => {
      return await get().cancelActiveTurn(sessionId)
    },

    resetActiveRunsTransient: async () => {
      runsEpoch += 1
      listSeq += 1
      lastKnownRunSessionIds = new Set()
      lastKnownActiveTurnKeys = new Set()
      lastKnownWaitingApprovalTurnIds = new Set()
      pendingBackgroundDrainChecks.clear()
      set({
        activeRuns: [],
        activeRunsSnapshotAtMs: null,
      } as unknown as Partial<T>)
      await detachSub()
    },
  }
}
