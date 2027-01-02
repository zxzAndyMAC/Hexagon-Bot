// V418 (§3): Single source of truth for active running-turn state, scoped ResyncRequired
// reconciliation, cancel turn resolution, and setActiveView('chat') self-healing.
import type {
  ActiveRunEntry,
  CanonicalSessionSnapshot,
  SessionId,
  StreamTopic,
  TurnId,
} from '@hexagon/protocol-ts'
import type { ResyncNotice } from '@/transport'

export interface LiveTurnIdentity {
  turn_id: TurnId
  status?: string
}

export interface RunningTurnTruthState {
  liveTurns: Record<SessionId, LiveTurnIdentity | undefined>
  liveTurnsBySession?: Record<SessionId, Record<TurnId, LiveTurnIdentity> | undefined>
  activeRuns?: readonly ActiveRunEntry[]
  snapshots: Record<SessionId, CanonicalSessionSnapshot | undefined>
}

function isLiveTurnActive(turn: LiveTurnIdentity | undefined): turn is LiveTurnIdentity {
  if (!turn || !turn.turn_id) return false
  return turn.status === undefined || turn.status === 'streaming'
}

function hasActiveLiveTurnInSession(
  bySession: Record<SessionId, Record<TurnId, LiveTurnIdentity> | undefined> | undefined,
  sessionId: SessionId,
): boolean {
  const map = bySession?.[sessionId]
  if (!map) return false
  return Object.values(map).some((t) => isLiveTurnActive(t))
}

/**
 * Single authoritative running-turn predicate unifying:
 * `liveTurns[sid]`, `liveTurnsBySession[sid]`, `activeRuns`, `snapshots[sid].summary.is_running`,
 * and `snapshots[sid].active_turns`.
 */
export function isSessionActivelyRunning(
  state: RunningTurnTruthState,
  sessionId: SessionId | null | undefined,
): boolean {
  if (!sessionId) return false
  if (isLiveTurnActive(state.liveTurns[sessionId])) return true
  if (hasActiveLiveTurnInSession(state.liveTurnsBySession, sessionId)) return true
  if (state.activeRuns?.some((r) => r.session_id === sessionId)) return true
  const snap = state.snapshots[sessionId]
  if (snap?.summary.is_running) return true
  if ((snap?.active_turns?.length ?? 0) > 0) return true
  return false
}

/**
 * Resolves the authoritative `turn_id` to cancel for `sessionId` across:
 * `liveTurns` -> `liveTurnsBySession` -> `activeRuns` -> `snapshots[sid].active_turns[0]`.
 */
export function resolveActiveTurnIdForCancel(
  state: RunningTurnTruthState,
  sessionId: SessionId | null | undefined,
): TurnId | null {
  if (!sessionId) return null
  const primary = state.liveTurns[sessionId]
  if (isLiveTurnActive(primary)) return primary.turn_id
  const bySess = state.liveTurnsBySession?.[sessionId]
  if (bySess) {
    for (const turn of Object.values(bySess)) {
      if (isLiveTurnActive(turn)) return turn.turn_id
    }
  }
  const activeRun = state.activeRuns?.find((r) => r.session_id === sessionId)
  if (activeRun?.turn_id) return activeRun.turn_id
  const snapTurn = state.snapshots[sessionId]?.active_turns?.[0]
  if (snapTurn?.turn_id) return snapTurn.turn_id
  return null
}

function isMatchingActiveSessionTimelineTopic(
  topic: StreamTopic | null | undefined,
  activeSessionId: SessionId,
): boolean {
  return Boolean(topic && topic.kind === 'session_timeline' && topic.session_id === activeSessionId)
}

/**
 * Returns `false` when a scoped `resync_required` targets an unrelated topic (such as
 * `Hiring`, `ComposeDraft`, `GroupTasks`, `BackendUpdate`, `ActiveRuns`, or another session),
 * guaranteeing healthy sibling `liveTurns` are never wiped.
 */
export function shouldResyncClearActiveSessionLiveTurns(
  notice: ResyncNotice,
  activeSessionId: SessionId | null | undefined,
  activeSessSnap: CanonicalSessionSnapshot | null | undefined,
): boolean {
  if (!activeSessionId || !activeSessSnap) return false
  if (notice.trigger === 'resync_required' && notice.topic != null) {
    return isMatchingActiveSessionTimelineTopic(notice.topic, activeSessionId)
  }
  return true
}

/**
 * Returns `true` when resubscribing the active session's `session_timeline` stream MUST omit
 * `sinceSeq` (`null` on wire) so the daemon replays `wire_log` from `seq=1` (`TurnStarted` +
 * accumulated deltas) rather than skipping `TurnStarted` and silently dropping subsequent deltas.
 */
export function shouldForceSessionTimelineReplay(
  notice: ResyncNotice,
  activeSessionId: SessionId | null | undefined,
  activeSessSnap: CanonicalSessionSnapshot | null | undefined,
  activeRuns?: readonly ActiveRunEntry[],
): boolean {
  if (!activeSessionId) return false
  if (
    notice.trigger === 'resync_required' &&
    notice.topic != null &&
    !isMatchingActiveSessionTimelineTopic(notice.topic, activeSessionId)
  ) {
    return false
  }
  return Boolean(
    activeSessSnap?.summary.is_running ||
      (activeSessSnap?.active_turns?.length ?? 0) > 0 ||
      activeRuns?.some((r) => r.session_id === activeSessionId),
  )
}

/**
 * Returns `true` when returning to the `'chat'` view finds an actively running session whose
 * `liveTurns[activeSessionId]` slot is missing and must be self-healed via `selectSession`.
 */
export function needsActiveRunningTurnRehydration(
  state: RunningTurnTruthState & { activeSessionId: SessionId | null },
): boolean {
  const sid = state.activeSessionId
  if (!sid) return false
  if (isLiveTurnActive(state.liveTurns[sid])) return false
  return isSessionActivelyRunning(state, sid)
}

/** Pure helper used by `store.ts` resync handler to preserve or prune `liveTurns` cleanly. */
export function pruneLiveTurnsForResync<T>(
  liveTurns: Record<SessionId, T>,
  liveTurnsBySession: Record<SessionId, Record<TurnId, T>>,
  activeSessionId: SessionId | null,
  shouldClear: boolean,
): {
  liveTurns: Record<SessionId, T>
  liveTurnsBySession: Record<SessionId, Record<TurnId, T>>
} {
  if (!shouldClear || !activeSessionId) {
    return { liveTurns, liveTurnsBySession }
  }
  const nextLiveTurns = { ...liveTurns }
  const nextLiveTurnsBySession = { ...liveTurnsBySession }
  delete nextLiveTurns[activeSessionId]
  delete nextLiveTurnsBySession[activeSessionId]
  return { liveTurns: nextLiveTurns, liveTurnsBySession: nextLiveTurnsBySession }
}
