// V43-TRACK-C (INV-V43-11): rAF-batched streaming delta coalescer, snapshot LRU pruner,
// and pure-chat default real-bot resolver (keeps `store.ts` net delta <= +20 L).
import type {
  AgentBackendStatus, Bot, CanonicalSessionSnapshot, FallbackChain, SessionId, StreamDeltaEvent, TurnId,
} from '@hexagon/protocol-ts'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import { isDemoBackend, isDemoBackendId } from '@/components/ui/routeCascaderHelpers'

export const SNAPSHOT_LRU_CAP = 4 as const

export function upsertRecordWithLru<V>(
  record: Record<string, V>,
  key: string,
  value: V,
  cap: number,
): Record<string, V> {
  const ordered = Object.keys(record).filter((k) => k !== key)
  ordered.push(key)
  const keepStart = Math.max(0, ordered.length - Math.max(1, cap))
  const next: Record<string, V> = {}
  for (let i = keepStart; i < ordered.length; i += 1) {
    const k = ordered[i]
    next[k] = k === key ? value : record[k]
  }
  return next
}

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
  firstTextAtMs: number | null
  authoritativeTtftMs: number | null
}

type DeltaBatchInput =
  | Extract<StreamDeltaEvent, { kind: 'text_delta' }>
  | Extract<StreamDeltaEvent, { kind: 'reasoning_delta' }>

export interface StreamDeltaCoalescer {
  enqueue: (delta: DeltaBatchInput, currentEpoch: number, currentLastSeq: number) => boolean
  flush: (sessionId?: SessionId) => void
  clear: (sessionId?: SessionId) => void
  dispose: () => void
  hasPending: (sessionId?: SessionId) => boolean
}

let forceRafModeForTest: boolean | null = null
export function setStreamCoalescerRafModeForTest(enabled: boolean | null): void {
  forceRafModeForTest = enabled
}

// V415 §4 (INV-V415-SEC4): Tracks active steered turns awaiting their first non-newline post-steer
// text delta so synthetic `\n\n` separators from native streams are stripped without bloating `store.ts`.
const postSteerTrimLeadingNewlinesKeys = new Set<string>()

function postSteerKey(sessionId: SessionId, turnId: TurnId): string {
  return `${sessionId}\0${turnId}`
}

export function markTurnPostSteerTrimLeadingNewlines(sessionId: SessionId, turnId: TurnId): void {
  postSteerTrimLeadingNewlinesKeys.add(postSteerKey(sessionId, turnId))
}

export function clearTurnPostSteerTrimLeadingNewlines(sessionId?: SessionId, turnId?: TurnId): void {
  if (sessionId === undefined) {
    postSteerTrimLeadingNewlinesKeys.clear()
    return
  }
  if (turnId !== undefined) {
    postSteerTrimLeadingNewlinesKeys.delete(postSteerKey(sessionId, turnId))
    return
  }
  const prefix = `${sessionId}\0`
  for (const key of postSteerTrimLeadingNewlinesKeys) {
    if (key.startsWith(prefix)) postSteerTrimLeadingNewlinesKeys.delete(key)
  }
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
  const pending = new Map<string, CoalescedLiveDelta>()
  let rafId: number | null = null

  const keyFor = (sessionId: SessionId, turnId: TurnId) => `${sessionId}\0${turnId}`

  const cancelScheduled = () => {
    if (rafId === null) return
    const id = rafId
    rafId = null
    if (opts?.cancelFrame) opts.cancelFrame(id)
    else if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(id)
  }

  const flush = (sessionId?: SessionId) => {
    if (sessionId !== undefined) {
      const matched: CoalescedLiveDelta[] = []
      for (const [k, item] of pending.entries()) {
        if (item.sessionId === sessionId) {
          matched.push(item)
          pending.delete(k)
        }
      }
      if (matched.length === 0) return
      if (pending.size === 0) cancelScheduled()
      onFlush(matched)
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
      const key = keyFor(sid, delta.turn_id)
      const prev = pending.get(key)
      const baseEpoch = prev ? prev.attemptEpoch : currentEpoch
      const baseSeq = prev ? prev.lastSeq : currentLastSeq
      if (delta.attempt_epoch < baseEpoch) return false
      if (delta.attempt_epoch === baseEpoch && delta.seq <= baseSeq) return false

      const epochAdvanced = delta.attempt_epoch > baseEpoch
      const next: CoalescedLiveDelta =
        prev && !epochAdvanced
          ? prev
          : {
              sessionId: sid, turnId: delta.turn_id, attemptEpoch: delta.attempt_epoch, lastSeq: delta.seq,
              resetText: epochAdvanced || Boolean(prev?.resetText),
              textDelta: '', reasoningDelta: '', reasoningElapsedMs: null, liveTokPerSec: null,
              firstTextAtMs: null, authoritativeTtftMs: null,
            }
      next.attemptEpoch = delta.attempt_epoch
      next.lastSeq = delta.seq
      if (delta.kind === 'text_delta') {
        let chunk = delta.delta
        if (postSteerTrimLeadingNewlinesKeys.has(key)) {
          chunk = chunk.replace(/^\n+/, '')
          if (chunk.length > 0) {
            postSteerTrimLeadingNewlinesKeys.delete(key)
          }
        }
        if (chunk.length > 0) {
          if (next.firstTextAtMs === null) next.firstTextAtMs = Date.now()
          if (
            next.authoritativeTtftMs === null &&
            delta.ttft_ms != null &&
            Number.isFinite(delta.ttft_ms) &&
            delta.ttft_ms > 0
          ) {
            next.authoritativeTtftMs = delta.ttft_ms
          }
        }
        next.textDelta += chunk
      } else {
        next.reasoningDelta += delta.delta
        next.reasoningElapsedMs = delta.elapsed_ms
        if (delta.live_tok_per_sec !== undefined) next.liveTokPerSec = delta.live_tok_per_sec
      }
      pending.set(key, next)
      schedule()
      return true
    },
    flush,
    clear: (sessionId) => {
      clearTurnPostSteerTrimLeadingNewlines(sessionId)
      if (sessionId !== undefined) {
        for (const [k, item] of pending.entries()) {
          if (item.sessionId === sessionId) pending.delete(k)
        }
        if (pending.size === 0) cancelScheduled()
      } else {
        pending.clear()
        cancelScheduled()
      }
    },
    dispose: () => {
      clearTurnPostSteerTrimLeadingNewlines()
      pending.clear()
      cancelScheduled()
    },
    hasPending: (sessionId) => {
      if (sessionId === undefined) return pending.size > 0
      for (const item of pending.values()) {
        if (item.sessionId === sessionId) return true
      }
      return false
    },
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

const LEGACY_OFFLINE_DEMO_NAME_RE = /^offline\s+demo$/i

export function isLegacyOfflineDemoName(name: string | null | undefined): boolean {
  return Boolean(name && LEGACY_OFFLINE_DEMO_NAME_RE.test(name.trim()))
}

export function isBotOnRealEngine(
  bot: Bot,
  fallbackChains: readonly FallbackChain[],
  backends: readonly AgentBackendStatus[],
  explicitBackendId?: string | null,
): boolean {
  const targetBackendId =
    explicitBackendId ??
    fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)?.slots[0]?.backend_id
  if (!targetBackendId) return false
  const backend = backends.find((b) => b.backend_id === targetBackendId)
  return backend ? !isDemoBackend(backend) : !isDemoBackendId(targetBackendId, backends)
}

export function formatBotDisplayNameForUi(
  bot: Bot | null | undefined,
  fallbackChains: readonly FallbackChain[],
  backends: readonly AgentBackendStatus[],
  fallbackLabel = 'Hexagon',
  explicitBackendId?: string | null,
): string {
  if (!bot) return fallbackLabel
  if (
    isLegacyOfflineDemoName(bot.display_name) &&
    isBotOnRealEngine(bot, fallbackChains, backends, explicitBackendId)
  ) {
    return fallbackLabel
  }
  return bot.display_name
}

export function pickPreferredDefaultBot(
  bots: readonly Bot[],
  fallbackChains: readonly FallbackChain[],
  backends: readonly AgentBackendStatus[],
): Bot | null {
  if (bots.length === 0) return null
  const isReadyReal = (bot: Bot) => {
    const slot0 = fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)?.slots[0]
    if (!slot0) return false
    const backend = backends.find((b) => b.backend_id === slot0.backend_id)
    return backend
      ? !isDemoBackend(backend) && isBackendDispatchReady(backend)
      : !isDemoBackendId(slot0.backend_id, backends)
  }
  const isReal = (bot: Bot) => {
    const slot0 = fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)?.slots[0]
    return slot0 ? !isDemoBackendId(slot0.backend_id, backends) : true
  }
  return (
    bots.find((bot) => isReadyReal(bot) && !isLegacyOfflineDemoName(bot.display_name)) ??
    bots.find(isReadyReal) ??
    bots.find((bot) => isReal(bot) && !isLegacyOfflineDemoName(bot.display_name)) ??
    bots.find(isReal) ??
    bots[0]
  )
}
