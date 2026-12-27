// V43-TRACK-C (INV-V43-11): rAF-batched streaming delta coalescer, snapshot LRU pruner,
// and pure-chat default real-bot resolver (keeps `store.ts` net delta <= +20 L).
import type {
  AgentBackendStatus, Bot, CanonicalSessionSnapshot, FallbackChain, SessionId, StreamDeltaEvent, TurnId,
} from '@hexagon/protocol-ts'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import { isDemoBackend, isDemoBackendId } from '@/components/ui/routeCascaderHelpers'

export const SNAPSHOT_LRU_CAP = 6 as const

export interface CoalescedLiveDelta {
  sessionId: SessionId
  turnId: TurnId
  attemptEpoch: number
  lastSeq: number
  resetText: boolean
  textDelta: string
  reasoningDelta: string
  reasoningElapsedMs: number | null
  liveTokPerSec: number | null
}

type DeltaBatchInput =
  | Extract<StreamDeltaEvent, { kind: 'text_delta' }>
  | Extract<StreamDeltaEvent, { kind: 'reasoning_delta' }>

export interface StreamDeltaCoalescer {
  enqueue: (delta: DeltaBatchInput, currentEpoch: number, currentLastSeq: number) => boolean
  flush: (sessionId?: SessionId) => void
  clear: (sessionId?: SessionId) => void
  hasPending: (sessionId?: SessionId) => boolean
}

let forceRafModeForTest: boolean | null = null
export function setStreamCoalescerRafModeForTest(enabled: boolean | null): void {
  forceRafModeForTest = enabled
}

function shouldBatchWithRaf(): boolean {
  if (forceRafModeForTest !== null) return forceRafModeForTest
  if (typeof requestAnimationFrame !== 'function') return false
  return !(typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent))
}

export function createStreamDeltaCoalescer(
  onFlush: (batches: CoalescedLiveDelta[]) => void,
  opts?: { scheduleFrame?: (cb: () => void) => number; cancelFrame?: (id: number) => void },
): StreamDeltaCoalescer {
  const pending = new Map<SessionId, CoalescedLiveDelta>()
  let rafId: number | null = null

  const cancelScheduled = () => {
    if (rafId === null) return
    const id = rafId
    rafId = null
    if (opts?.cancelFrame) opts.cancelFrame(id)
    else if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(id)
  }

  const flush = (sessionId?: SessionId) => {
    if (sessionId !== undefined) {
      const item = pending.get(sessionId)
      if (!item) return
      pending.delete(sessionId)
      if (pending.size === 0) cancelScheduled()
      onFlush([item])
      return
    }
    cancelScheduled()
    if (pending.size === 0) return
    const batches = [...pending.values()]
    pending.clear()
    onFlush(batches)
  }

  const schedule = () => {
    if (rafId !== null) return
    if (opts?.scheduleFrame) {
      rafId = opts.scheduleFrame(() => { rafId = null; flush() })
      return
    }
    if (shouldBatchWithRaf()) {
      rafId = requestAnimationFrame(() => { rafId = null; flush() })
    } else {
      flush()
    }
  }

  return {
    enqueue: (delta, currentEpoch, currentLastSeq) => {
      const sid = delta.session_id
      const prev = pending.get(sid)
      const baseEpoch = prev && prev.turnId === delta.turn_id ? prev.attemptEpoch : currentEpoch
      const baseSeq = prev && prev.turnId === delta.turn_id ? prev.lastSeq : currentLastSeq
      if (delta.attempt_epoch < baseEpoch) return false
      if (delta.attempt_epoch === baseEpoch && delta.seq <= baseSeq) return false

      const epochAdvanced = delta.attempt_epoch > baseEpoch
      const next: CoalescedLiveDelta =
        prev && prev.turnId === delta.turn_id && !epochAdvanced
          ? prev
          : {
              sessionId: sid, turnId: delta.turn_id, attemptEpoch: delta.attempt_epoch, lastSeq: delta.seq,
              resetText: epochAdvanced || Boolean(prev?.turnId === delta.turn_id && prev.resetText),
              textDelta: '', reasoningDelta: '', reasoningElapsedMs: null, liveTokPerSec: null,
            }
      next.attemptEpoch = delta.attempt_epoch
      next.lastSeq = delta.seq
      if (delta.kind === 'text_delta') next.textDelta += delta.delta
      else {
        next.reasoningDelta += delta.delta
        next.reasoningElapsedMs = delta.elapsed_ms
        if (delta.live_tok_per_sec !== undefined) next.liveTokPerSec = delta.live_tok_per_sec
      }
      pending.set(sid, next)
      schedule()
      return true
    },
    flush,
    clear: (sessionId) => {
      if (sessionId !== undefined) { pending.delete(sessionId); if (pending.size === 0) cancelScheduled() }
      else { pending.clear(); cancelScheduled() }
    },
    hasPending: (sessionId) => (sessionId !== undefined ? pending.has(sessionId) : pending.size > 0),
  }
}

export function upsertSnapshotWithLru(
  snapshots: Record<SessionId, CanonicalSessionSnapshot>,
  sessionId: SessionId,
  snapshot: CanonicalSessionSnapshot,
  pinnedSessionIds: Iterable<SessionId | null | undefined>,
  cap = SNAPSHOT_LRU_CAP,
): Record<SessionId, CanonicalSessionSnapshot> {
  const pinned = new Set<SessionId>([sessionId])
  for (const id of pinnedSessionIds) if (id) pinned.add(id)
  const ordered = Object.keys(snapshots).filter((k) => k !== sessionId)
  ordered.push(sessionId)
  const effectiveCap = Math.max(cap, pinned.size)
  const keep = new Set<SessionId>(pinned)
  for (let i = ordered.length - 1; i >= 0 && keep.size < effectiveCap; i -= 1) keep.add(ordered[i])
  const next: Record<SessionId, CanonicalSessionSnapshot> = {}
  for (const k of ordered) if (keep.has(k)) next[k] = k === sessionId ? snapshot : snapshots[k]
  return next
}

export function pickPreferredDefaultBot(
  bots: readonly Bot[],
  fallbackChains: readonly FallbackChain[],
  backends: readonly AgentBackendStatus[],
): Bot | null {
  if (bots.length === 0) return null
  const readyReal = bots.find((bot) => {
    const slot0 = fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)?.slots[0]
    if (!slot0) return false
    const backend = backends.find((b) => b.backend_id === slot0.backend_id)
    return backend ? !isDemoBackend(backend) && isBackendDispatchReady(backend) : !isDemoBackendId(slot0.backend_id, backends)
  })
  if (readyReal) return readyReal
  return bots.find((bot) => {
    const slot0 = fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)?.slots[0]
    return slot0 ? !isDemoBackendId(slot0.backend_id, backends) : true
  }) ?? bots[0]
}
