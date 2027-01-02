// D42-1 + W33A Daily Usability & Honest Live Steer Slice:
// Per-session queued messages while streaming, auto-relay on completion,
// real `SteerTurn` live steering with authoritative 4-state disposition (zero silent resend on `unknown`),
// explicit `interruptAndRequeueQueued` for `cancel_and_requeue` backends,
// automatic localStorage unsent draft persistence, prompt history, and Stash/Restore Draft.
import {
  MAX_STEER_ATTACHMENT_TOKENS,
  MAX_STEER_TEXT_BYTES,
  type AttachmentToken,
  type BackendId,
  type BotId,
  type CanonicalSessionSnapshot,
  type ProtocolError,
  type SafeU64,
  type SessionId,
  type SteerDisposition,
  type StreamDeltaEvent,
  type ToolReceiptSummary,
  type TurnId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { composeOutgoingMessage } from '@/lib/markdownComposer'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError } from '@/transport'
import { canAutoDrainAfterSnapshot, hasUnresolvedTrailingFailure } from './activeRunsSlice'
import {
  createDraftPersistenceHandlers,
  readPersistedDrafts,
  writePersistedDraft,
} from './draftPersistence'
import { readW3Storage, writeW3Storage } from './storage'
import {
  clearTurnPostSteerTrimLeadingNewlines,
  markTurnPostSteerTrimLeadingNewlines,
  type CoalescedLiveDelta,
} from './streamDeltaCoalescer'
import type {
  ComposerQueueSlice,
  ComposerSendSnapshot,
  QueuePausedReason,
  QueuedComposerMessage,
  SteerOutcomeRecord,
  W3Slice,
  W3SliceHost,
} from './w3Types'

export { readPersistedDrafts, writePersistedDraft }
export type { QueuePausedReason }

export interface LiveTurnSlot {
  session_id: SessionId
  turn_id: TurnId
  bot_id: BotId
  attempt_epoch: SafeU64
  last_seq: SafeU64
  backend_id: BackendId
  model_id: string
  text: string
  reasoning: string
  reasoning_elapsed_ms: SafeU64
  live_tok_per_sec: number | null
  started_at_local_ms?: number | null
  ttft_ms?: number | null
  tool_receipts: ToolReceiptSummary[]
  status: 'streaming' | 'completed' | 'failed' | 'cancelled'
  error: ProtocolError | null
}

export interface LastCompletedRate {
  tokPerSec: number
  observedAtMs: number
  ttftMs: number | null
  turnKey: string
}

export interface ComposerQueueV45Extensions {
  queuePausedReasonBySession: Record<SessionId, QueuePausedReason | null>
  liveTurnsBySession: Record<SessionId, Record<TurnId, LiveTurnSlot>>
  lastCompletedRate: LastCompletedRate | null
  recordCompletedTurnRate: (
    sessionId: SessionId,
    turnId: TurnId,
    liveTokPerSec: number | null | undefined,
    ttftMs?: number | null,
  ) => void
  setQueuePausedReason: (sessionId: SessionId, reason: QueuePausedReason | null) => void
  continueQueuedMessages: (sessionId: SessionId) => Promise<boolean>
  flushAllPendingDraftSaves: () => Promise<void>
  onSessionQueueMutated: (sessionId: SessionId) => void
  cancelPendingDraftSaveForRetire: (sessionId: SessionId) => Promise<void>
  onQueuedItemRetiredBySend: (sessionId: SessionId, retiredItemId: string, preRetireRev?: SafeU64) => void
  getPendingRetireQueuedItemId: (sessionId: SessionId) => string | null
  recordInitialSnapshotHeadSeq: (sessionId: SessionId, headSeq: SafeU64) => void
  registerDispatchedTurns: (sessionId: SessionId, turnIds: readonly TurnId[]) => void
  isReplayedActiveTurnStarted: (sessionId: SessionId, turnId: TurnId) => boolean
  recordObservedTurnTtft: (
    turnId: TurnId,
    attemptEpoch: SafeU64,
    ttftMs: number | null | undefined,
  ) => void
  getObservedTurnTtft: (turnId: TurnId, attemptEpoch: SafeU64) => number | null
  getObservedTurnTtftByTurnId: (turnId: TurnId) => number | null
  resolveLiveTurnTtft: (cur: LiveTurnSlot, batch: CoalescedLiveDelta) => number | null
  isStaleReplayedTurnStarted: (
    sessionId: SessionId,
    turnId: TurnId,
    timestampMs?: SafeU64 | null,
  ) => boolean
  isStaleReplayedTurnCompleted: (
    sessionId: SessionId,
    turnId: TurnId,
    committedSeq: SafeU64 | null | undefined,
  ) => boolean
  noteWaveTurnStarted: (sessionId: SessionId, turnId: TurnId, fresh: LiveTurnSlot) => void
  noteWaveTurnSettled: (
    sessionId: SessionId,
    turnId: TurnId,
    outcome: 'completed' | 'failed' | 'cancelled',
    opts?: { errorCode?: string | null },
  ) => { remainingCount: number; waveHadFailure: boolean }
  reconcileSessionQueueAfterSnapshot: (
    sessionId: SessionId,
    snapshot: CanonicalSessionSnapshot | null,
    opts?: { autoDrain?: boolean; recordInitialHeadSeq?: boolean },
  ) => void
}

export function projectPrimaryLiveTurn(
  turns: Record<TurnId, LiveTurnSlot> | undefined,
): LiveTurnSlot | undefined {
  if (!turns) return undefined
  const values = Object.values(turns)
  if (values.length === 0) return undefined
  for (let i = values.length - 1; i >= 0; i -= 1) {
    if (values[i].status === 'streaming') return values[i]
  }
  return values[values.length - 1]
}

const MAX_PROMPT_HISTORY_PER_SESSION = 50
const PROMPT_HISTORY_KEY = 'promptHistoryBySession'
export const OBSERVED_TTFT_LRU_CAP = 256 as const

const utf8Encoder = new TextEncoder()
function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).length
}

function isPendingSteerUnknown(
  steerSeq: SafeU64 | null | undefined,
  reason: string | null | undefined,
): boolean {
  if (steerSeq == null) return false
  const normalized = (reason ?? '').trim().toLowerCase()
  if (!normalized) return false
  return (
    normalized.includes('awaiting') ||
    normalized.includes('pending') ||
    normalized.includes('tool boundary')
  )
}

function steerPreviewMatches(localPreview: string, deltaPreview: string): boolean {
  const a = localPreview.trim()
  const b = deltaPreview.trim()
  if (!a || !b) return false
  return a === b || a.startsWith(b) || b.startsWith(a)
}

interface PendingSteerEntry {
  steerSeq: SafeU64
  turnId: TurnId
  queueItemId: string | null
  preview: string
  reason: string | null
  registeredAtMs: number
}

interface EarlyConfirmedSteerEvent {
  turnId: TurnId
  preview: string
  timestampMs: SafeU64
}

export function createComposerQueueSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ComposerQueueSlice & ComposerQueueV45Extensions {
  let qSeq = 0
  const inFlightQueueDispatch = new Set<SessionId>()
  const activeSendLockBySession = new Set<SessionId>()
  const completedTurnWhileSteeringBySession = new Map<SessionId, TurnId>()
  const completedTurnWhileQueueDispatchBySession = new Map<SessionId, TurnId>()
  const pendingRetireQueuedItemIdBySession = new Map<SessionId, string>()
  const waveHadFailureBySession = new Map<SessionId, boolean>()
  const waveWasCancelledBySession = new Map<SessionId, boolean>()
  interface SessionSnapshotBaseline {
    headSeq: SafeU64
    updatedAtMs: SafeU64
    isIdle: boolean
    activeTurnIds: Set<TurnId>
    committedTurnIds: Set<TurnId>
  }
  const initialSnapshotBaselineBySession = new Map<SessionId, SessionSnapshotBaseline>()
  const dispatchedTurnIdsBySession = new Map<SessionId, Set<TurnId>>()
  const observedTtftByTurn = new Map<string, number>()
  const pendingSteersBySession = new Map<SessionId, PendingSteerEntry[]>()
  const earlyInjectedDuringSteerRpcBySession = new Map<SessionId, EarlyConfirmedSteerEvent[]>()

  const isStreamingTurnActive = (sessionId: SessionId, turnId: TurnId): boolean => {
    const ext = getExt()
    const slot =
      ext.liveTurnsBySession?.[sessionId]?.[turnId] ??
      ((ext.liveTurns[sessionId] as LiveTurnSlot | undefined)?.turn_id === turnId
        ? (ext.liveTurns[sessionId] as LiveTurnSlot)
        : undefined)
    return Boolean(slot && slot.status === 'streaming')
  }

  const settlePendingSteersForSession = (sessionId: SessionId, turnId?: TurnId) => {
    const earlyList = earlyInjectedDuringSteerRpcBySession.get(sessionId)
    if (earlyList) {
      if (turnId === undefined) {
        earlyInjectedDuringSteerRpcBySession.delete(sessionId)
      } else {
        const remainingEarly = earlyList.filter((e) => e.turnId !== turnId)
        if (remainingEarly.length === 0) earlyInjectedDuringSteerRpcBySession.delete(sessionId)
        else earlyInjectedDuringSteerRpcBySession.set(sessionId, remainingEarly)
      }
    }
    const list = pendingSteersBySession.get(sessionId)
    if (!list || list.length === 0) return
    const settled: PendingSteerEntry[] = []
    const remaining: PendingSteerEntry[] = []
    for (const entry of list) {
      if (turnId === undefined || entry.turnId === turnId) settled.push(entry)
      else remaining.push(entry)
    }
    if (settled.length === 0) return
    if (remaining.length === 0) pendingSteersBySession.delete(sessionId)
    else pendingSteersBySession.set(sessionId, remaining)
    const lastUnconfirmed = settled[settled.length - 1]
    set((s) => {
      const prev = s.lastSteerOutcomeBySession[sessionId]
      // Only update the status banner when it still belongs to this settled turn (or is empty),
      // turning an active pending-confirmation state into an honest terminal `unknown` notice without auto-resend.
      if (prev && prev.turnId !== lastUnconfirmed.turnId) return {} as Partial<T>
      return {
        lastSteerOutcomeBySession: {
          ...s.lastSteerOutcomeBySession,
          [sessionId]: {
            turnId: lastUnconfirmed.turnId,
            disposition: 'unknown',
            preview: lastUnconfirmed.preview,
            reason: lastUnconfirmed.reason,
            updatedAtMs: Date.now(),
            steerSeq: lastUnconfirmed.steerSeq,
            pendingConfirmation: false,
          },
        },
      } as Partial<T>
    })
  }

  const findPendingSteerIndex = (
    list: readonly PendingSteerEntry[],
    turnId: TurnId,
    deltaSteerSeq: SafeU64 | null,
    deltaPreview: string,
  ): number => {
    if (deltaSteerSeq != null) {
      const bySeq = list.findIndex((e) => e.turnId === turnId && e.steerSeq === deltaSteerSeq)
      if (bySeq >= 0) return bySeq
    }
    const byPreview = list.findIndex(
      (e) => e.turnId === turnId && steerPreviewMatches(e.preview, deltaPreview),
    )
    if (byPreview >= 0) return byPreview
    return list.findIndex((e) => e.turnId === turnId)
  }

  const ttftCacheKey = (turnId: TurnId, attemptEpoch: SafeU64) => `${turnId}:${attemptEpoch}`

  const recordObservedTurnTtftInternal = (
    turnId: TurnId,
    attemptEpoch: SafeU64,
    ttftMs: number | null | undefined,
  ) => {
    if (ttftMs == null || !Number.isFinite(ttftMs) || ttftMs <= 0) return
    const key = ttftCacheKey(turnId, attemptEpoch)
    if (observedTtftByTurn.has(key)) observedTtftByTurn.delete(key)
    observedTtftByTurn.set(key, ttftMs)
    while (observedTtftByTurn.size > OBSERVED_TTFT_LRU_CAP) {
      const oldest = observedTtftByTurn.keys().next().value
      if (oldest === undefined) break
      observedTtftByTurn.delete(oldest)
    }
  }

  const getObservedTurnTtftInternal = (turnId: TurnId, attemptEpoch: SafeU64): number | null => {
    const key = ttftCacheKey(turnId, attemptEpoch)
    const val = observedTtftByTurn.get(key)
    if (val === undefined) return null
    observedTtftByTurn.delete(key)
    observedTtftByTurn.set(key, val)
    return val
  }

  const getObservedTurnTtftByTurnIdInternal = (turnId: TurnId): number | null => {
    const prefix = `${turnId}:`
    let matched: number | null = null
    for (const [k, v] of observedTtftByTurn.entries()) {
      if (k.startsWith(prefix)) matched = v
    }
    return matched
  }
  const recordBaselineFromSnapshot = (sessionId: SessionId, snapshot: CanonicalSessionSnapshot) => {
    const activeTurnIds = new Set<TurnId>((snapshot.active_turns ?? []).map((t) => t.turn_id))
    const committedTurnIds = new Set<TurnId>()
    for (const entry of snapshot.entries ?? []) {
      if (
        entry.kind.kind === 'assistant_message' &&
        entry.kind.turn_id &&
        !activeTurnIds.has(entry.kind.turn_id)
      ) {
        committedTurnIds.add(entry.kind.turn_id)
      }
    }
    initialSnapshotBaselineBySession.set(sessionId, {
      headSeq: snapshot.head_seq,
      updatedAtMs: snapshot.summary.updated_at_ms,
      isIdle: !snapshot.summary.is_running && activeTurnIds.size === 0,
      activeTurnIds,
      committedTurnIds,
    })
  }
  const nextQueueId = () => {
    qSeq += 1
    return `qmsg_${Date.now()}_${qSeq}`
  }
  const draftHandlers = createDraftPersistenceHandlers(set, get)
  const getExt = () => get() as unknown as T & ComposerQueueV45Extensions

  const setPaused = (sessionId: SessionId, reason: QueuePausedReason | null) => {
    set((s) => {
      const prev = (s as unknown as Partial<ComposerQueueV45Extensions>).queuePausedReasonBySession ?? {}
      if ((prev[sessionId] ?? null) === reason) return {} as Partial<T>
      return {
        queuePausedReasonBySession: { ...prev, [sessionId]: reason },
      } as unknown as Partial<T>
    })
  }

  return {
    queuedMessagesBySession: {},
    queuePausedReasonBySession: {},
    liveTurnsBySession: {},
    lastCompletedRate: null,
    promptHistoryBySession: readW3Storage<Record<SessionId, string[]>>(PROMPT_HISTORY_KEY, {}),
    promptHistoryCursorBySession: {},
    stashedDraftBySession: {},
    stashedAttachmentsBySession: {},
    stashedRichAttachmentsBySession: {},
    stashedPastedSnippetsBySession: {},
    draftSaveWarningBySession: {},
    draftRevisionBySession: {},
    draftConflictBySession: {},
    lastSteerOutcomeBySession: {},
    steeringInFlightBySession: {},
    ...draftHandlers,
    clearSessionDraftPersistence: (sessionId: SessionId) => {
      pendingSteersBySession.delete(sessionId)
      earlyInjectedDuringSteerRpcBySession.delete(sessionId)
      clearTurnPostSteerTrimLeadingNewlines(sessionId)
      draftHandlers.clearSessionDraftPersistence(sessionId)
    },

    setQueuePausedReason: setPaused,

    recordCompletedTurnRate: (
      sessionId: SessionId,
      turnId: TurnId,
      liveTokPerSec: number | null | undefined,
      ttftMs?: number | null,
    ) => {
      if (liveTokPerSec == null || !Number.isFinite(liveTokPerSec) || liveTokPerSec <= 0) return
      const validTtft = ttftMs != null && Number.isFinite(ttftMs) && ttftMs > 0 ? ttftMs : null
      set({
        lastCompletedRate: {
          tokPerSec: liveTokPerSec,
          observedAtMs: Date.now(),
          ttftMs: validTtft,
          turnKey: `${sessionId}:${turnId}`,
        },
      } as unknown as Partial<T>)
    },

    getPendingRetireQueuedItemId: (sessionId: SessionId) =>
      pendingRetireQueuedItemIdBySession.get(sessionId) ?? null,

    recordInitialSnapshotHeadSeq: (sessionId: SessionId, headSeq: SafeU64) => {
      const prev = initialSnapshotBaselineBySession.get(sessionId)
      initialSnapshotBaselineBySession.set(sessionId, {
        headSeq,
        updatedAtMs: prev?.updatedAtMs ?? 0,
        isIdle: prev?.isIdle ?? true,
        activeTurnIds: prev?.activeTurnIds ?? new Set<TurnId>(),
        committedTurnIds: prev?.committedTurnIds ?? new Set<TurnId>(),
      })
    },

    registerDispatchedTurns: (sessionId: SessionId, turnIds: readonly TurnId[]) => {
      if (turnIds.length > 0) {
        let bucket = dispatchedTurnIdsBySession.get(sessionId)
        if (!bucket) {
          bucket = new Set<TurnId>()
          dispatchedTurnIdsBySession.set(sessionId, bucket)
        }
        for (const tid of turnIds) bucket.add(tid)
      }
      waveHadFailureBySession.set(sessionId, false)
      waveWasCancelledBySession.set(sessionId, false)
      setPaused(sessionId, null)
    },

    isReplayedActiveTurnStarted: (sessionId: SessionId, turnId: TurnId) => {
      const baseline = initialSnapshotBaselineBySession.get(sessionId)
      if (baseline?.activeTurnIds.has(turnId)) return true
      if (dispatchedTurnIdsBySession.get(sessionId)?.has(turnId)) return false
      if (!baseline) return false
      return (get().activeRuns ?? []).some(
        (r) =>
          r.session_id === sessionId &&
          r.turn_id === turnId &&
          r.started_at_ms <= baseline.updatedAtMs,
      )
    },

    recordObservedTurnTtft: recordObservedTurnTtftInternal,
    getObservedTurnTtft: getObservedTurnTtftInternal,
    getObservedTurnTtftByTurnId: getObservedTurnTtftByTurnIdInternal,

    resolveLiveTurnTtft: (cur: LiveTurnSlot, batch: CoalescedLiveDelta) => {
      // Priority 1: Daemon-authoritative monotonic TTFT from first non-empty text_delta.
      if (
        batch.authoritativeTtftMs != null &&
        Number.isFinite(batch.authoritativeTtftMs) &&
        batch.authoritativeTtftMs > 0
      ) {
        recordObservedTurnTtftInternal(batch.turnId, batch.attemptEpoch, batch.authoritativeTtftMs)
        return batch.authoritativeTtftMs
      }
      // Priority 2: Already latched for this attempt epoch or Scenario A observed cache.
      const sameEpoch = !batch.resetText && batch.attemptEpoch === cur.attempt_epoch
      if (sameEpoch && cur.ttft_ms != null && Number.isFinite(cur.ttft_ms) && cur.ttft_ms > 0) {
        recordObservedTurnTtftInternal(batch.turnId, batch.attemptEpoch, cur.ttft_ms)
        return cur.ttft_ms
      }
      const cached = getObservedTurnTtftInternal(batch.turnId, batch.attemptEpoch)
      if (cached != null && cached > 0) return cached
      // Priority 3: Local monotonic-ish delta ONLY when this turn was NOT replayed (`started_at_local_ms != null`).
      if (batch.firstTextAtMs != null && cur.started_at_local_ms != null) {
        const measured = Math.max(1, batch.firstTextAtMs - cur.started_at_local_ms)
        recordObservedTurnTtftInternal(batch.turnId, batch.attemptEpoch, measured)
        return measured
      }
      // Priority 4: Honest null — never fabricate TTFT from IPC replay latency.
      return null
    },

    isStaleReplayedTurnStarted: (
      sessionId: SessionId,
      turnId: TurnId,
      timestampMs?: SafeU64 | null,
    ) => {
      if (dispatchedTurnIdsBySession.get(sessionId)?.has(turnId)) return false
      const baseline = initialSnapshotBaselineBySession.get(sessionId)
      if (!baseline) return false
      if (baseline.activeTurnIds.has(turnId)) return false
      if (baseline.committedTurnIds.has(turnId)) return true
      if (
        baseline.isIdle &&
        timestampMs != null &&
        baseline.updatedAtMs > 0 &&
        timestampMs <= baseline.updatedAtMs
      ) {
        return true
      }
      return false
    },

    isStaleReplayedTurnCompleted: (
      sessionId: SessionId,
      turnId: TurnId,
      committedSeq: SafeU64 | null | undefined,
    ) => {
      if (dispatchedTurnIdsBySession.get(sessionId)?.has(turnId)) return false
      const baseline = initialSnapshotBaselineBySession.get(sessionId)
      if (baseline) {
        if (committedSeq != null && committedSeq <= baseline.headSeq) return true
        if (baseline.activeTurnIds.has(turnId)) return false
        if (baseline.committedTurnIds.has(turnId)) return true
      }
      const ext = getExt()
      if (ext.liveTurnsBySession?.[sessionId]?.[turnId]) return false
      if ((ext.liveTurns[sessionId] as LiveTurnSlot | undefined)?.turn_id === turnId) return false
      return false
    },

    noteWaveTurnStarted: (sessionId: SessionId, turnId: TurnId, fresh: LiveTurnSlot) => {
      const prevMap = getExt().liveTurnsBySession?.[sessionId]
      const isNewWave = !prevMap || Object.keys(prevMap).length === 0
      if (isNewWave) {
        waveHadFailureBySession.set(sessionId, false)
        waveWasCancelledBySession.set(sessionId, false)
      }
      const replayed = getExt().isReplayedActiveTurnStarted(sessionId, turnId)
      const activeRunTtft =
        (get().activeRuns ?? []).find(
          (r) => r.session_id === sessionId && r.turn_id === turnId && r.ttft_ms != null && r.ttft_ms > 0,
        )?.ttft_ms ?? null
      const observedTtft = getObservedTurnTtftInternal(turnId, fresh.attempt_epoch)
      const hydratedTtft =
        (fresh.ttft_ms != null && Number.isFinite(fresh.ttft_ms) && fresh.ttft_ms > 0
          ? fresh.ttft_ms
          : null) ??
        activeRunTtft ??
        observedTtft ??
        null
      if (hydratedTtft != null && hydratedTtft > 0) {
        recordObservedTurnTtftInternal(turnId, fresh.attempt_epoch, hydratedTtft)
      }
      const stamped: LiveTurnSlot = {
        ...fresh,
        started_at_local_ms: replayed
          ? null
          : fresh.started_at_local_ms !== undefined
            ? fresh.started_at_local_ms
            : Date.now(),
        ttft_ms: hydratedTtft,
      }
      set((s) => {
        const curBySess = (s as unknown as Partial<ComposerQueueV45Extensions>).liveTurnsBySession ?? {}
        const nextSessTurns = { ...(curBySess[sessionId] ?? {}), [turnId]: stamped }
        const projected = projectPrimaryLiveTurn(nextSessTurns)
        const nextLive = { ...s.liveTurns }
        if (projected) nextLive[sessionId] = projected
        else delete nextLive[sessionId]
        const prevPaused = (s as unknown as Partial<ComposerQueueV45Extensions>).queuePausedReasonBySession ?? {}
        return {
          liveTurnsBySession: { ...curBySess, [sessionId]: nextSessTurns },
          liveTurns: nextLive,
          ...(isNewWave && (prevPaused[sessionId] ?? null) !== null
            ? { queuePausedReasonBySession: { ...prevPaused, [sessionId]: null } }
            : {}),
          sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: true } : x)),
        } as unknown as Partial<T>
      })
    },

    noteWaveTurnSettled: (
      sessionId: SessionId,
      turnId: TurnId,
      outcome: 'completed' | 'failed' | 'cancelled',
      opts?: { errorCode?: string | null },
    ) => {
      settlePendingSteersForSession(sessionId, turnId)
      clearTurnPostSteerTrimLeadingNewlines(sessionId, turnId)
      const ext = getExt()
      const hasActiveTurn = Boolean(
        ext.liveTurnsBySession?.[sessionId]?.[turnId] ||
          (ext.liveTurns[sessionId] as LiveTurnSlot | undefined)?.turn_id === turnId,
      )
      const wasDispatched = Boolean(dispatchedTurnIdsBySession.get(sessionId)?.has(turnId))
      dispatchedTurnIdsBySession.get(sessionId)?.delete(turnId)
      const pruneCancelledApprovals = (
        entries: T['needsYouEntries'],
        pruneUntrackedTurn: boolean,
      ): T['needsYouEntries'] | null => {
        const filtered = entries.filter((entry) => {
          if (entry.detail.kind !== 'tool_approval') return true
          if (entry.detail.session_id !== sessionId) return true
          if (entry.detail.turn_id != null) return entry.detail.turn_id !== turnId
          return !pruneUntrackedTurn
        })
        return filtered.length !== entries.length ? filtered : null
      }
      if (!hasActiveTurn && !wasDispatched) {
        const remainingCount = Object.keys(ext.liveTurnsBySession?.[sessionId] ?? {}).length
        if (outcome === 'cancelled') {
          set((s) => {
            const pruned = pruneCancelledApprovals(s.needsYouEntries, remainingCount === 0)
            return pruned ? ({ needsYouEntries: pruned } as Partial<T>) : ({} as Partial<T>)
          })
          void get().refreshNeedsYou(null).catch(() => {})
        }
        return { remainingCount, waveHadFailure: Boolean(waveHadFailureBySession.get(sessionId)) }
      }
      if (outcome === 'failed' || opts?.errorCode === 'unknown_side_effect_in_flight') {
        waveHadFailureBySession.set(sessionId, true)
      } else if (outcome === 'cancelled') {
        waveWasCancelledBySession.set(sessionId, true)
      }
      let remainingCount = 0
      set((s) => {
        const curBySess = (s as unknown as Partial<ComposerQueueV45Extensions>).liveTurnsBySession ?? {}
        const sessTurns = curBySess[sessionId]
        const nextSessTurns: Record<TurnId, LiveTurnSlot> = sessTurns ? { ...sessTurns } : {}
        delete nextSessTurns[turnId]
        remainingCount = Object.keys(nextSessTurns).length
        const nextBySess = { ...curBySess }
        if (remainingCount === 0) delete nextBySess[sessionId]
        else nextBySess[sessionId] = nextSessTurns
        const projected = projectPrimaryLiveTurn(nextSessTurns)
        const nextLive = { ...s.liveTurns }
        if (projected) nextLive[sessionId] = projected
        else if (!nextLive[sessionId] || (nextLive[sessionId] as LiveTurnSlot).turn_id === turnId) {
          delete nextLive[sessionId]
        }
        const prunedNeedsYou =
          outcome === 'cancelled'
            ? pruneCancelledApprovals(s.needsYouEntries, remainingCount === 0)
            : null
        return {
          liveTurnsBySession: nextBySess,
          liveTurns: nextLive,
          ...(prunedNeedsYou ? { needsYouEntries: prunedNeedsYou } : {}),
          ...(remainingCount === 0
            ? {
                sessions: s.sessions.map((x) =>
                  x.session_id === sessionId ? { ...x, is_running: false } : x,
                ),
              }
            : {}),
        } as unknown as Partial<T>
      })
      if (outcome === 'cancelled') {
        void get().refreshNeedsYou(null).catch(() => {})
        void get().refreshSessionSnapshot(sessionId).catch(() => {})
      }
      const waveHadFailure = Boolean(waveHadFailureBySession.get(sessionId))
      const waveWasCancelled = Boolean(waveWasCancelledBySession.get(sessionId))
      const curPaused = getExt().queuePausedReasonBySession?.[sessionId] ?? null
      if (
        remainingCount === 0 &&
        (get().queuedMessagesBySession[sessionId]?.length ?? 0) > 0 &&
        curPaused !== 'restored_after_restart'
      ) {
        if (waveHadFailure) {
          setPaused(sessionId, 'previous_turn_failed')
        } else if (waveWasCancelled) {
          setPaused(sessionId, 'user_stopped')
        }
      }
      return { remainingCount, waveHadFailure }
    },

    reconcileSessionQueueAfterSnapshot: (
      sessionId: SessionId,
      snapshot: CanonicalSessionSnapshot | null,
      opts?: { autoDrain?: boolean; recordInitialHeadSeq?: boolean },
    ) => {
      if (snapshot && opts?.recordInitialHeadSeq) {
        recordBaselineFromSnapshot(sessionId, snapshot)
      }
      if (!snapshot) return
      const daemonIdle = !snapshot.summary.is_running && (snapshot.active_turns?.length ?? 0) === 0
      if (!daemonIdle) return
      // Reconcile stale local live turns, dispatched IDs, pending steers, and stale session running flags against authoritative idle daemon snapshot.
      settlePendingSteersForSession(sessionId)
      dispatchedTurnIdsBySession.delete(sessionId)
      const ext = getExt()
      const hasLive = Boolean(ext.liveTurns[sessionId] || ext.liveTurnsBySession?.[sessionId])
      const hasStaleSessionRunning = Boolean(
        ext.sessions.find((x) => x.session_id === sessionId)?.is_running,
      )
      if (hasLive || hasStaleSessionRunning) {
        set((s) => {
          const curBySess = { ...((s as unknown as Partial<ComposerQueueV45Extensions>).liveTurnsBySession ?? {}) }
          delete curBySess[sessionId]
          const nextLive = { ...s.liveTurns }
          delete nextLive[sessionId]
          return {
            ...(hasLive ? { liveTurnsBySession: curBySess, liveTurns: nextLive } : {}),
            sessions: s.sessions.map((x) =>
              x.session_id === sessionId ? { ...x, is_running: false } : x,
            ),
          } as unknown as Partial<T>
        })
      }
      const queuedCount = get().queuedMessagesBySession[sessionId]?.length ?? 0
      if (queuedCount === 0) return
      const curPaused = getExt().queuePausedReasonBySession?.[sessionId] ?? null
      if (curPaused != null) return
      const sessionErrCode = (
        get() as unknown as {
          sessionErrors?: Record<SessionId, { error?: { code?: string | null } } | null | undefined>
        }
      ).sessionErrors?.[sessionId]?.error?.code
      const hadFailure =
        Boolean(waveHadFailureBySession.get(sessionId)) ||
        sessionErrCode === 'unknown_side_effect_in_flight' ||
        hasUnresolvedTrailingFailure(snapshot)
      if (hadFailure) {
        setPaused(sessionId, 'previous_turn_failed')
        return
      }
      if (waveWasCancelledBySession.get(sessionId)) {
        setPaused(sessionId, 'user_stopped')
        return
      }
      if (
        opts?.autoDrain &&
        canAutoDrainAfterSnapshot({
          snapshot,
          queuedCount,
          pausedReason: curPaused,
          hasLiveTurns: false,
          dispatchInFlight: get().isQueueDispatchInFlight(sessionId),
          sessionErrorCode: sessionErrCode,
          waveHadFailure: false,
        })
      ) {
        void get().relayNextQueuedMessage(sessionId)
      }
    },

    continueQueuedMessages: async (sessionId: SessionId) => {
      waveHadFailureBySession.set(sessionId, false)
      waveWasCancelledBySession.set(sessionId, false)
      setPaused(sessionId, null)
      return await get().relayNextQueuedMessage(sessionId)
    },

    isQueueDispatchInFlight: (sessionId: SessionId) =>
      inFlightQueueDispatch.has(sessionId) || Boolean(get().steeringInFlightBySession[sessionId]),

    markTurnCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => {
      if (get().steeringInFlightBySession[sessionId]) {
        completedTurnWhileSteeringBySession.set(sessionId, turnId)
      } else if (inFlightQueueDispatch.has(sessionId)) {
        completedTurnWhileQueueDispatchBySession.set(sessionId, turnId)
      }
    },

    consumeCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => {
      const recorded = completedTurnWhileSteeringBySession.get(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      return recorded === turnId
    },

    clearCompletedWhileSteering: (sessionId: SessionId) => {
      completedTurnWhileSteeringBySession.delete(sessionId)
      completedTurnWhileQueueDispatchBySession.delete(sessionId)
    },

    clearQueueDispatchGuards: () => {
      inFlightQueueDispatch.clear()
      activeSendLockBySession.clear()
      completedTurnWhileSteeringBySession.clear()
      completedTurnWhileQueueDispatchBySession.clear()
      pendingRetireQueuedItemIdBySession.clear()
    },

    resetComposerQueueTransient: () => {
      inFlightQueueDispatch.clear()
      activeSendLockBySession.clear()
      completedTurnWhileSteeringBySession.clear()
      completedTurnWhileQueueDispatchBySession.clear()
      pendingRetireQueuedItemIdBySession.clear()
      waveHadFailureBySession.clear()
      waveWasCancelledBySession.clear()
      initialSnapshotBaselineBySession.clear()
      dispatchedTurnIdsBySession.clear()
      observedTtftByTurn.clear()
      pendingSteersBySession.clear()
      earlyInjectedDuringSteerRpcBySession.clear()
      draftHandlers.resetDraftPersistenceTransient()
      set({
        queuePausedReasonBySession: {},
        liveTurnsBySession: {},
        lastCompletedRate: null,
        lastSteerOutcomeBySession: {},
        steeringInFlightBySession: {},
      } as unknown as Partial<T>)
    },

    enqueueComposerMessage: (sessionId: SessionId, text: string, mentions: BotId[] = []) => {
      const trimmed = text.trim()
      if (!trimmed) return null
      const item: QueuedComposerMessage = {
        id: nextQueueId(),
        sessionId,
        text: trimmed,
        mentions: [...mentions],
        createdAtMs: Date.now(),
      }
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: [...(s.queuedMessagesBySession[sessionId] ?? []), item],
        },
        draftsBySession: { ...s.draftsBySession, [sessionId]: '' },
      }) as Partial<T>)
      if (get().client.mode === 'demo') {
        writePersistedDraft(sessionId, '')
      } else {
        draftHandlers.onSessionQueueMutated(sessionId)
      }
      return item
    },

    submitComposerMessage: async (sessionId: SessionId, opts?: { explicitText?: string; mentions?: BotId[] }) => {
      // INV-V44-07 + INV-V45-07: Synchronously snapshot composer state BEFORE any `await` and split
      // `isSessionExecuting` vs `hasQueuedItems` so idle sessions with residual queued items NEVER self-lock.
      const s = get()
      const ext = getExt()
      const explicitText = opts?.explicitText
      const mentions = opts?.mentions ?? []
      const rawDraft = explicitText === undefined ? (s.draftsBySession[sessionId] ?? '') : explicitText
      const snippets = explicitText === undefined ? [...(s.pastedSnippetsBySession[sessionId] ?? [])] : []
      const attachments = explicitText === undefined ? [...(s.attachmentsBySession[sessionId] ?? [])] : []
      const richAttachments = explicitText === undefined ? [...(s.richAttachmentsBySession?.[sessionId] ?? [])] : []
      const hasSendableRich = richAttachments.some((a) => !a.missingOnDisk)
      const composedText =
        explicitText !== undefined
          ? explicitText.trim()
          : snippets.length > 0
            ? composeOutgoingMessage(rawDraft, snippets)
            : rawDraft.trim()

      const hasPayload = composedText.length > 0 || attachments.length > 0 || hasSendableRich
      if (!hasPayload) return 'noop'

      const isPlainTextOnly = composedText.length > 0 && attachments.length === 0 && !hasSendableRich
      const sessionRunning = Boolean(
        s.sessions.find((x) => x.session_id === sessionId)?.is_running ||
          s.snapshots[sessionId]?.summary.is_running ||
          (s.snapshots[sessionId]?.active_turns?.length ?? 0) > 0,
      )
      const hasLiveTurns = Boolean(
        s.liveTurns[sessionId] || Object.keys(ext.liveTurnsBySession?.[sessionId] ?? {}).length > 0,
      )
      const isSessionExecuting = Boolean(
        hasLiveTurns ||
          s.isQueueDispatchInFlight(sessionId) ||
          activeSendLockBySession.has(sessionId) ||
          sessionRunning,
      )
      const hasQueuedItems = (s.queuedMessagesBySession[sessionId]?.length ?? 0) > 0

      const enqueuePlainText = (preserveCurrentDraft: boolean) => {
        if (!preserveCurrentDraft) {
          const queued = get().enqueueComposerMessage(sessionId, composedText, mentions)
          if (queued && snippets.length > 0) {
            get().clearPastedSnippets?.(sessionId)
          }
          return Boolean(queued)
        }
        const trimmed = composedText.trim()
        if (!trimmed) return false
        const item: QueuedComposerMessage = {
          id: nextQueueId(),
          sessionId,
          text: trimmed,
          mentions: [...mentions],
          createdAtMs: Date.now(),
        }
        set((cur) => ({
          queuedMessagesBySession: {
            ...cur.queuedMessagesBySession,
            [sessionId]: [...(cur.queuedMessagesBySession[sessionId] ?? []), item],
          },
        }) as Partial<T>)
        draftHandlers.onSessionQueueMutated(sessionId)
        return true
      }

      if (isSessionExecuting && isPlainTextOnly) {
        return enqueuePlainText(explicitText !== undefined) ? 'queued' : 'noop'
      }

      // INV-V45-07: Idle session with residual queued items -> append FIFO, clear paused reason,
      // and immediately drain `#1` via `relayNextQueuedMessage` (0 self-lock!).
      if (!isSessionExecuting && hasQueuedItems && isPlainTextOnly) {
        if (!enqueuePlainText(explicitText !== undefined)) return 'noop'
        waveHadFailureBySession.set(sessionId, false)
        waveWasCancelledBySession.set(sessionId, false)
        setPaused(sessionId, null)
        await get().relayNextQueuedMessage(sessionId)
        return 'queued'
      }

      const snapshot: ComposerSendSnapshot = {
        rawDraft,
        snippets,
        attachments,
        richAttachments,
        composedText,
      }
      const client = s.client
      activeSendLockBySession.add(sessionId)
      draftHandlers.beginPendingUserSend(sessionId)
      try {
        const ok = await get().sendMessage(sessionId, explicitText, mentions, { snapshot })
        if (ok) return 'sent'
        // If daemon rejected with busy `conflict` at a turn boundary, automatically fall back to FIFO enqueue (0 loss).
        if (get().client === client && isPlainTextOnly) {
          const curErr = (
            get() as unknown as {
              sessionErrors?: Record<string, { error?: { code?: string | null } } | null | undefined>
            }
          ).sessionErrors?.[sessionId]
          if (curErr?.error?.code === 'conflict') {
            const curDraft = get().draftsBySession[sessionId] ?? ''
            const userTypedMore = explicitText !== undefined || (curDraft.length > 0 && curDraft !== rawDraft)
            if (enqueuePlainText(userTypedMore)) {
              if (!userTypedMore && snippets.length > 0) {
                get().clearPastedSnippets?.(sessionId)
              }
              set((cur) => {
                const errs = (
                  cur as unknown as {
                    sessionErrors?: Record<string, unknown>
                  }
                ).sessionErrors
                if (!errs || !(sessionId in errs)) return {} as Partial<T>
                return { sessionErrors: { ...errs, [sessionId]: null } } as unknown as Partial<T>
              })
              return 'queued'
            }
          }
        }
        return 'noop'
      } finally {
        activeSendLockBySession.delete(sessionId)
        draftHandlers.endPendingUserSend(sessionId)
      }
    },

    removeQueuedMessage: (sessionId: SessionId, id: string) => {
      set((s) => {
        const nextList = (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id)
        return {
          queuedMessagesBySession: {
            ...s.queuedMessagesBySession,
            [sessionId]: nextList,
          },
        } as Partial<T>
      })
      if ((get().queuedMessagesBySession[sessionId]?.length ?? 0) === 0) {
        setPaused(sessionId, null)
      }
      draftHandlers.onSessionQueueMutated(sessionId)
    },

    editQueuedMessage: (sessionId: SessionId, id: string) => {
      const list = get().queuedMessagesBySession[sessionId] ?? []
      const target = list.find((m) => m.id === id)
      if (!target) return null
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
        draftsBySession: { ...s.draftsBySession, [sessionId]: target.text },
      }) as Partial<T>)
      if ((get().queuedMessagesBySession[sessionId]?.length ?? 0) === 0) {
        setPaused(sessionId, null)
      }
      if (get().client.mode === 'demo') {
        writePersistedDraft(sessionId, target.text)
      } else {
        draftHandlers.onSessionQueueMutated(sessionId)
      }
      return target.text
    },

    relayNextQueuedMessage: async (sessionId: SessionId) => {
      if (inFlightQueueDispatch.has(sessionId) || get().steeringInFlightBySession[sessionId]) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      if (list.length === 0) return false
      const head = list[0]
      const client = get().client
      let dispatchedOk = false
      completedTurnWhileQueueDispatchBySession.delete(sessionId)
      inFlightQueueDispatch.add(sessionId)
      setPaused(sessionId, null)
      try {
        // INV-V47F6-01: Flush dirty queued head to server BEFORE popping locally and before SendMessage(retire_queued_item_id).
        await draftHandlers.cancelPendingDraftSaveForRetire(sessionId)
        if (get().client !== client) return false
        const currentList = get().queuedMessagesBySession[sessionId] ?? []
        const headIdx = currentList.findIndex((m) => m.id === head.id)
        if (headIdx < 0) return false
        const preRetireRev = get().draftRevisionBySession[sessionId] ?? 0
        const rest = [...currentList.slice(0, headIdx), ...currentList.slice(headIdx + 1)]
        set((s) => ({
          queuedMessagesBySession: {
            ...s.queuedMessagesBySession,
            [sessionId]: rest,
          },
        }) as Partial<T>)
        pendingRetireQueuedItemIdBySession.set(sessionId, head.id)
        const ok = await get().sendMessage(sessionId, head.text, head.mentions, { isolateComposer: true })
        if (get().client !== client) return false
        if (!ok) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [head, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          draftHandlers.onSessionQueueMutated(sessionId)
          get().pushToast({ tone: 'err', text: i18n.t('chat.queuedRelayFailed') })
          return false
        }
        dispatchedOk = true
        draftHandlers.onQueuedItemRetiredBySend(sessionId, head.id, preRetireRev)
        return true
      } finally {
        pendingRetireQueuedItemIdBySession.delete(sessionId)
        inFlightQueueDispatch.delete(sessionId)
        const completedDuringDispatch = completedTurnWhileQueueDispatchBySession.has(sessionId)
        completedTurnWhileQueueDispatchBySession.delete(sessionId)
        if (dispatchedOk && completedDuringDispatch && get().client === client) {
          const remainingQueued = get().queuedMessagesBySession[sessionId]?.length ?? 0
          if (remainingQueued > 0 && getExt().queuePausedReasonBySession?.[sessionId] == null) {
            const curSnap = get().snapshots[sessionId] ?? null
            const snapIdle = Boolean(
              curSnap && !curSnap.summary.is_running && (curSnap.active_turns?.length ?? 0) === 0,
            )
            if (snapIdle) {
              getExt().reconcileSessionQueueAfterSnapshot(sessionId, curSnap, { autoDrain: true })
            } else {
              void get()
                .refreshSessionSnapshot(sessionId)
                .then((fresh) => {
                  if (get().client !== client) return
                  getExt().reconcileSessionQueueAfterSnapshot(
                    sessionId,
                    fresh ?? get().snapshots[sessionId] ?? null,
                    { autoDrain: true },
                  )
                })
                .catch(() => {})
            }
          }
        }
      }
    },

    steerActiveTurn: async (
      sessionId: SessionId,
      turnId: TurnId,
      text: string,
      opts?: { queueItemId?: string; attachmentTokens?: AttachmentToken[] },
    ): Promise<SteerDisposition | null> => {
      if (get().steeringInFlightBySession[sessionId] || inFlightQueueDispatch.has(sessionId)) return null
      const trimmed = text.trim()
      if (!trimmed) return null
      if (trimmed.startsWith('/')) {
        get().pushToast({ tone: 'err', text: i18n.t('composerQueue.steerSlashForbidden') })
        return null
      }
      if (utf8ByteLength(trimmed) > MAX_STEER_TEXT_BYTES) {
        get().pushToast({
          tone: 'err',
          text: i18n.t('composerQueue.steerTooLarge', { maxBytes: MAX_STEER_TEXT_BYTES }),
        })
        return null
      }
      const attachmentTokens = opts?.attachmentTokens ?? []
      if (attachmentTokens.length > MAX_STEER_ATTACHMENT_TOKENS) {
        get().pushToast({
          tone: 'err',
          text: i18n.t('composerQueue.steerTooManyAttachments', { max: MAX_STEER_ATTACHMENT_TOKENS }),
        })
        return null
      }

      const client = get().client
      inFlightQueueDispatch.add(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      let resolvedDisposition: SteerDisposition | null = null
      set((s) => ({
        steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: true },
      }) as Partial<T>)

      try {
        const res = await client.command({
          op: 'steer_turn',
          session_id: sessionId,
          turn_id: turnId,
          text: trimmed,
          ...(attachmentTokens.length > 0 ? { attachment_tokens: attachmentTokens } : {}),
        })
        if (get().client !== client) return null
        if (res.op !== 'turn_steered') return null

        resolvedDisposition = res.disposition
        const preview = trimmed.slice(0, 120)
        const steerSeq = res.steer_seq ?? null
        const queueItemId = opts?.queueItemId
        // Check if an async `StreamDeltaEvent::TurnSteered(injected)` already arrived while this RPC was in flight.
        let earlyConfirmed: EarlyConfirmedSteerEvent | null = null
        if (res.disposition === 'unknown' || res.disposition === 'injected') {
          const earlyBucket = earlyInjectedDuringSteerRpcBySession.get(sessionId)
          if (earlyBucket && earlyBucket.length > 0) {
            const previewMatchIdx = earlyBucket.findIndex(
              (e) => e.turnId === res.turn_id && steerPreviewMatches(preview, e.preview),
            )
            const matchIdx =
              previewMatchIdx >= 0
                ? previewMatchIdx
                : earlyBucket.findIndex((e) => e.turnId === res.turn_id)
            if (matchIdx >= 0) {
              earlyConfirmed = earlyBucket[matchIdx]
              earlyBucket.splice(matchIdx, 1)
              if (earlyBucket.length === 0) earlyInjectedDuringSteerRpcBySession.delete(sessionId)
            }
          }
        }

        const effectiveDisposition: SteerDisposition =
          res.disposition === 'unknown' && earlyConfirmed ? 'injected' : res.disposition
        const pendingConfirmation =
          effectiveDisposition === 'unknown' &&
          isPendingSteerUnknown(steerSeq, res.reason) &&
          !completedTurnWhileSteeringBySession.has(sessionId) &&
          isStreamingTurnActive(sessionId, res.turn_id)

        if (pendingConfirmation && steerSeq != null) {
          const bucket = pendingSteersBySession.get(sessionId) ?? []
          const existingIdx = bucket.findIndex(
            (e) => e.turnId === res.turn_id && e.steerSeq === steerSeq,
          )
          const entry: PendingSteerEntry = {
            steerSeq,
            turnId: res.turn_id,
            queueItemId: queueItemId ?? null,
            preview,
            reason: res.reason ?? null,
            registeredAtMs: Date.now(),
          }
          if (existingIdx >= 0) bucket[existingIdx] = entry
          else bucket.push(entry)
          pendingSteersBySession.set(sessionId, bucket)
        }

        const remainingPendingForTurn = (pendingSteersBySession.get(sessionId) ?? []).filter(
          (e) => e.turnId === res.turn_id,
        )
        const activePending =
          remainingPendingForTurn.length > 0
            ? remainingPendingForTurn[remainingPendingForTurn.length - 1]
            : null

        const outcome: SteerOutcomeRecord =
          effectiveDisposition === 'injected' && activePending
            ? {
                turnId: activePending.turnId,
                disposition: 'unknown',
                preview: activePending.preview,
                reason: activePending.reason,
                updatedAtMs: earlyConfirmed?.timestampMs ?? Date.now(),
                steerSeq: activePending.steerSeq,
                pendingConfirmation: true,
              }
            : {
                turnId: res.turn_id,
                disposition: effectiveDisposition,
                preview: earlyConfirmed?.preview ?? preview,
                reason: effectiveDisposition === 'injected' ? null : (res.reason ?? null),
                updatedAtMs: earlyConfirmed?.timestampMs ?? Date.now(),
                steerSeq,
                pendingConfirmation,
              }
        // Honest disposition routing:
        // - `injected` / `interrupted_for_requeue`: remove from queue (delivered or superseded).
        // - `queued_after_active`: keep in queue so normal turn-completion drain sends it once.
        // - `unknown`: MUST remove from auto-drain queue to prevent duplicate silent resend!
        const shouldRemoveQueued =
          Boolean(queueItemId) &&
          (res.disposition === 'injected' ||
            res.disposition === 'unknown' ||
            res.disposition === 'interrupted_for_requeue')

        set((s) => ({
          lastSteerOutcomeBySession: {
            ...s.lastSteerOutcomeBySession,
            [sessionId]: outcome,
          },
          ...(shouldRemoveQueued
            ? {
                queuedMessagesBySession: {
                  ...s.queuedMessagesBySession,
                  [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== queueItemId),
                },
              }
            : {}),
        }) as Partial<T>)
        if (shouldRemoveQueued) {
          draftHandlers.onSessionQueueMutated(sessionId)
        }
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
      } finally {
        inFlightQueueDispatch.delete(sessionId)
        const earlyBucket = earlyInjectedDuringSteerRpcBySession.get(sessionId)
        if (earlyBucket) {
          const remaining = earlyBucket.filter((e) => e.turnId !== turnId)
          if (remaining.length === 0) earlyInjectedDuringSteerRpcBySession.delete(sessionId)
          else earlyInjectedDuringSteerRpcBySession.set(sessionId, remaining)
        }
        if (get().client === client) {
          set((s) => ({
            steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: false },
          }) as Partial<T>)
        }
      }

      // Always consume the turn-completion marker recorded while steering was in flight,
      // and drain ONLY when this exact turn completed cleanly and disposition is safe (`queued_after_active`/`injected`).
      const turnCompletedWhileSteering = get().consumeCompletedWhileSteering(sessionId, turnId)
      if (
        get().client === client &&
        turnCompletedWhileSteering &&
        !get().liveTurns[sessionId] &&
        (get().queuedMessagesBySession[sessionId]?.length ?? 0) > 0 &&
        (resolvedDisposition === 'queued_after_active' || resolvedDisposition === 'injected') &&
        !inFlightQueueDispatch.has(sessionId)
      ) {
        void get().relayNextQueuedMessage(sessionId)
      }

      return resolvedDisposition
    },

    interruptAndRequeueQueued: async (sessionId: SessionId, id: string) => {
      if (inFlightQueueDispatch.has(sessionId) || get().steeringInFlightBySession[sessionId]) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      const target = list.find((m) => m.id === id)
      if (!target) return false
      const client = get().client
      inFlightQueueDispatch.add(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      // Remove chosen item from queue and lock controls first so turn completion won't double-send it.
      set((s) => ({
        steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: true },
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
      }) as Partial<T>)
      try {
        const cancelled = await get().cancelActiveTurn(sessionId)
        if (get().client !== client) return false
        if (!cancelled) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [target, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          return false
        }
        await draftHandlers.cancelPendingDraftSaveForRetire(sessionId)
        if (get().client !== client) return false
        pendingRetireQueuedItemIdBySession.set(sessionId, target.id)
        const ok = await get().sendMessage(sessionId, target.text, target.mentions, { isolateComposer: true })
        if (get().client !== client) return false
        if (!ok) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [target, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          draftHandlers.onSessionQueueMutated(sessionId)
          get().pushToast({ tone: 'err', text: i18n.t('chat.queuedRelayFailed') })
          return false
        }
        draftHandlers.onQueuedItemRetiredBySend(sessionId, target.id)
        return true
      } finally {
        pendingRetireQueuedItemIdBySession.delete(sessionId)
        inFlightQueueDispatch.delete(sessionId)
        completedTurnWhileSteeringBySession.delete(sessionId)
        if (get().client === client) {
          set((s) => ({
            steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: false },
          }) as Partial<T>)
        }
      }
    },

    recordTurnSteeredEvent: (delta: Extract<StreamDeltaEvent, { kind: 'turn_steered' }>) => {
      const sessionId = delta.session_id
      const deltaSteerSeq = (delta as { steer_seq?: SafeU64 | null }).steer_seq ?? null
      const pendingList = pendingSteersBySession.get(sessionId)
      let matched: PendingSteerEntry | null = null
      if (pendingList && pendingList.length > 0) {
        if (delta.disposition === 'interrupted_for_requeue') {
          const remaining = pendingList.filter((e) => e.turnId !== delta.turn_id)
          if (remaining.length === 0) pendingSteersBySession.delete(sessionId)
          else pendingSteersBySession.set(sessionId, remaining)
        } else {
          const idx = findPendingSteerIndex(pendingList, delta.turn_id, deltaSteerSeq, delta.preview)
          if (idx >= 0) {
            matched = pendingList[idx]
            pendingList.splice(idx, 1)
            if (pendingList.length === 0) pendingSteersBySession.delete(sessionId)
          }
        }
      }

      if (
        !matched &&
        delta.disposition === 'injected' &&
        get().steeringInFlightBySession[sessionId]
      ) {
        const earlyBucket = earlyInjectedDuringSteerRpcBySession.get(sessionId) ?? []
        earlyBucket.push({
          turnId: delta.turn_id,
          preview: delta.preview,
          timestampMs: delta.timestamp_ms,
        })
        earlyInjectedDuringSteerRpcBySession.set(sessionId, earlyBucket)
      }

      const remainingForTurn = (pendingSteersBySession.get(sessionId) ?? []).filter(
        (e) => e.turnId === delta.turn_id,
      )
      const nextPending =
        remainingForTurn.length > 0 ? remainingForTurn[remainingForTurn.length - 1] : null
      let removedResidualQueueItem = false

      if (delta.disposition === 'injected') {
        markTurnPostSteerTrimLeadingNewlines(sessionId, delta.turn_id)
      }

      set((s) => {
        const prev = s.lastSteerOutcomeBySession[sessionId]
        const curQueue = s.queuedMessagesBySession[sessionId] ?? []
        const filteredQueue =
          matched?.queueItemId && curQueue.some((m) => m.id === matched.queueItemId)
            ? curQueue.filter((m) => m.id !== matched.queueItemId)
            : null
        if (filteredQueue) removedResidualQueueItem = true

        const nextOutcome: SteerOutcomeRecord = nextPending
          ? {
              turnId: nextPending.turnId,
              disposition: 'unknown',
              preview: nextPending.preview,
              reason: nextPending.reason,
              updatedAtMs: delta.timestamp_ms,
              steerSeq: nextPending.steerSeq,
              pendingConfirmation: true,
            }
          : {
              turnId: delta.turn_id,
              disposition: delta.disposition,
              preview: delta.preview,
              reason:
                delta.disposition === 'unknown'
                  ? (matched?.reason ?? (prev && prev.turnId === delta.turn_id ? prev.reason : null))
                  : null,
              updatedAtMs: delta.timestamp_ms,
              steerSeq: matched?.steerSeq ?? deltaSteerSeq ?? null,
              pendingConfirmation: false,
            }

        let liveTurnPatch: Partial<ComposerQueueV45Extensions> & {
          liveTurns?: T['liveTurns']
        } = {}
        if (delta.disposition === 'injected') {
          const curBySessMap =
            (s as unknown as Partial<ComposerQueueV45Extensions>).liveTurnsBySession ?? {}
          const curSessTurns = curBySessMap[sessionId]
          const curPrimary = s.liveTurns[sessionId] as LiveTurnSlot | undefined
          const curSlot =
            curSessTurns?.[delta.turn_id] ??
            (curPrimary?.turn_id === delta.turn_id ? curPrimary : undefined)
          if (curSlot && delta.attempt_epoch >= curSlot.attempt_epoch) {
            const updatedSlot: LiveTurnSlot = {
              ...curSlot,
              attempt_epoch: Math.max(curSlot.attempt_epoch, delta.attempt_epoch),
              last_seq: Math.max(curSlot.last_seq, delta.seq),
              text: '',
            }
            const nextSessTurns = { ...(curSessTurns ?? {}), [delta.turn_id]: updatedSlot }
            liveTurnPatch = {
              liveTurnsBySession: { ...curBySessMap, [sessionId]: nextSessTurns },
              ...(curPrimary?.turn_id === delta.turn_id
                ? { liveTurns: { ...s.liveTurns, [sessionId]: updatedSlot } }
                : {}),
            }
          }
        }

        return {
          lastSteerOutcomeBySession: {
            ...s.lastSteerOutcomeBySession,
            [sessionId]: nextOutcome,
          },
          ...(filteredQueue
            ? {
                queuedMessagesBySession: {
                  ...s.queuedMessagesBySession,
                  [sessionId]: filteredQueue,
                },
              }
            : {}),
          ...liveTurnPatch,
        } as unknown as Partial<T>
      })
      if (removedResidualQueueItem) {
        draftHandlers.onSessionQueueMutated(sessionId)
      }
      if (delta.disposition === 'injected') {
        void get().refreshSessionSnapshot(sessionId).catch(() => {})
      }
    },

    dismissSteerOutcome: (sessionId: SessionId) => {
      if (!get().lastSteerOutcomeBySession[sessionId]) return
      set((s) => ({
        lastSteerOutcomeBySession: {
          ...s.lastSteerOutcomeBySession,
          [sessionId]: null,
        },
      }) as Partial<T>)
    },

    recordSentPrompt: (sessionId: SessionId, text: string) => {
      const trimmed = text.trim()
      if (!trimmed) return
      set((s) => {
        const prev = s.promptHistoryBySession[sessionId] ?? []
        const deduped = prev[prev.length - 1] === trimmed ? prev : [...prev, trimmed].slice(-MAX_PROMPT_HISTORY_PER_SESSION)
        const nextMap = { ...s.promptHistoryBySession, [sessionId]: deduped }
        writeW3Storage(PROMPT_HISTORY_KEY, nextMap)
        return {
          promptHistoryBySession: nextMap,
          promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: -1 },
        } as Partial<T>
      })
    },

    navigatePromptHistory: (sessionId: SessionId, direction: 'up' | 'down') => {
      const state = get()
      const history = state.promptHistoryBySession[sessionId] ?? []
      if (history.length === 0) return null
      const curCursor = state.promptHistoryCursorBySession[sessionId] ?? -1

      let nextCursor: number
      if (direction === 'up') {
        nextCursor = curCursor === -1 ? history.length - 1 : Math.max(0, curCursor - 1)
      } else {
        if (curCursor === -1) return null
        nextCursor = curCursor + 1 >= history.length ? -1 : curCursor + 1
      }

      const nextText = nextCursor === -1 ? '' : history[nextCursor] ?? ''
      set((s) => ({
        promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: nextCursor },
      }) as Partial<T>)
      state.setSessionDraft(sessionId, nextText)
      return nextText
    },

    resetPromptHistoryCursor: (sessionId: SessionId) => {
      if ((get().promptHistoryCursorBySession[sessionId] ?? -1) === -1) return
      set((s) => ({
        promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: -1 },
      }) as Partial<T>)
    },

    toggleStashDraft: (sessionId: SessionId) => {
      const state = get()
      const currentDraft = state.draftsBySession[sessionId] ?? ''
      const currentAttachments = state.attachmentsBySession[sessionId] ?? []
      const currentRichAttachments = state.richAttachmentsBySession?.[sessionId] ?? []
      const currentPasted = state.pastedSnippetsBySession[sessionId] ?? []
      const hasCurrentContent =
        currentDraft.trim().length > 0 ||
        currentAttachments.length > 0 ||
        currentRichAttachments.length > 0 ||
        currentPasted.length > 0

      const stashedText = state.stashedDraftBySession[sessionId] ?? null
      const stashedAtts = state.stashedAttachmentsBySession[sessionId] ?? null
      const stashedRich = state.stashedRichAttachmentsBySession[sessionId] ?? null
      const stashedPasted = state.stashedPastedSnippetsBySession[sessionId] ?? null
      const hasStashedContent =
        Boolean(stashedText && stashedText.trim().length > 0) ||
        Boolean(stashedAtts && stashedAtts.length > 0) ||
        Boolean(stashedRich && stashedRich.length > 0) ||
        Boolean(stashedPasted && stashedPasted.length > 0)

      if (hasCurrentContent) {
        set((s) => ({
          stashedDraftBySession: {
            ...s.stashedDraftBySession,
            [sessionId]: currentDraft.trim().length > 0 ? currentDraft : null,
          },
          stashedAttachmentsBySession: {
            ...s.stashedAttachmentsBySession,
            [sessionId]: currentAttachments.length > 0 ? [...currentAttachments] : null,
          },
          stashedRichAttachmentsBySession: {
            ...s.stashedRichAttachmentsBySession,
            [sessionId]: currentRichAttachments.length > 0 ? [...currentRichAttachments] : null,
          },
          stashedPastedSnippetsBySession: {
            ...s.stashedPastedSnippetsBySession,
            [sessionId]: currentPasted.length > 0 ? [...currentPasted] : null,
          },
          draftsBySession: { ...s.draftsBySession, [sessionId]: stashedText ?? '' },
          attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: stashedAtts ? [...stashedAtts] : [] },
          richAttachmentsBySession: {
            ...(s.richAttachmentsBySession ?? {}),
            [sessionId]: stashedRich ? [...stashedRich] : [],
          },
          pastedSnippetsBySession: {
            ...s.pastedSnippetsBySession,
            [sessionId]: stashedPasted ? [...stashedPasted] : [],
          },
        }) as Partial<T>)
        draftHandlers.onSessionDraftMutated(sessionId, 'stash')
        return 'stashed'
      }

      if (hasStashedContent) {
        set((s) => ({
          stashedDraftBySession: { ...s.stashedDraftBySession, [sessionId]: null },
          stashedAttachmentsBySession: { ...s.stashedAttachmentsBySession, [sessionId]: null },
          stashedRichAttachmentsBySession: { ...s.stashedRichAttachmentsBySession, [sessionId]: null },
          stashedPastedSnippetsBySession: { ...s.stashedPastedSnippetsBySession, [sessionId]: null },
          draftsBySession: { ...s.draftsBySession, [sessionId]: stashedText ?? '' },
          attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: stashedAtts ? [...stashedAtts] : [] },
          richAttachmentsBySession: {
            ...(s.richAttachmentsBySession ?? {}),
            [sessionId]: stashedRich ? [...stashedRich] : [],
          },
          pastedSnippetsBySession: {
            ...s.pastedSnippetsBySession,
            [sessionId]: stashedPasted ? [...stashedPasted] : [],
          },
        }) as Partial<T>)
        draftHandlers.onSessionDraftMutated(sessionId, 'stash')
        return 'restored'
      }

      return 'noop'
    },
  }
}
