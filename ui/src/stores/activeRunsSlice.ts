// Wave 3.4B Unified Active Runs Projection Slice (D42-2 / D40 anti-bloat).
// Single authoritative projection feeding ONLY the 3 existing UI surfaces:
// 1) SidebarSessionsList, 2) GroupTasksDrawer, 3) SidebarFooterDock + Keep Awake popovers.
// Zero 4th monitor panel, zero polling timers, zero idle wakeups when 0 runs are active.
import type { ActiveRunEntry, CanonicalSessionSnapshot, SafeU64, SessionId } from '@hexagon/protocol-ts'
import type { StreamSubscriptionHandle } from '@/transport'
import { findLastUserIndexInActiveEpoch } from './sessionEpochSlice'
import type { W3Slice, W3SliceHost } from './w3Types'

export type ActiveRunsQueuePausedReason = 'previous_turn_failed' | 'restored_after_restart' | null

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
    const nextRunIds = new Set(runs.map((r) => r.session_id))
    lastKnownRunSessionIds = nextRunIds
    set((s) => {
      const ext = s as unknown as {
        liveTurnsBySession?: Record<SessionId, Record<string, unknown>>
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
      return patch
    })
    scheduleBackgroundAutoDrainChecks(prevRunIds, runs)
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
      pendingBackgroundDrainChecks.clear()
      set({
        activeRuns: [],
        activeRunsSnapshotAtMs: null,
      } as unknown as Partial<T>)
      await detachSub()
    },
  }
}
