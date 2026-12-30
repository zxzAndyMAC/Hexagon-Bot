// Pure 4-phase TPS/TTFT tail state machine for SidebarFooterDock (INV-USAGE-13 + V411 §6).
// active (<= 8s) -> streaming (active turn, 0 timers) / tail (8s..180s, dimmed) -> idle (> 180s, 0 timers).
import type { MeasurementSource, UsageMicroCardTick } from '@hexagon/protocol-ts'

export const LIVE_RATE_ACTIVE_MS = 8_000
export const LIVE_RATE_TAIL_MS = 180_000
export type LiveRatePhase = 'active' | 'streaming' | 'tail' | 'idle'

export interface LiveRateSample {
  tokPerSec: number
  measurementSource: MeasurementSource
  observedAtMs: number
  ttftMs: number | null
  turnKey: string | null
}

export interface LiveRateCompletionFallback {
  tokPerSec: number | null
  ttftMs: number | null
  measurementSource?: MeasurementSource
  turnKey?: string | null
  observedAtMs?: number | null
}

export interface LiveRateActiveContext {
  active: boolean
  phase?: 'thinking' | 'streaming' | string | null
  liveTtftMs?: number | null
}

export interface LiveRateView {
  phase: LiveRatePhase
  tokPerSec: number | null
  measurementSource: MeasurementSource
  ttftMs: number | null
  nextTransitionMs: number | null
  activePhase?: 'thinking' | 'streaming' | string | null
}

const positiveFinite = (n: number | null | undefined): number | null =>
  n != null && Number.isFinite(n) && n > 0 ? n : null

export function ingestLiveRateSample(
  prev: LiveRateSample | null,
  tick: UsageMicroCardTick | null,
  completion: LiveRateCompletionFallback | null = null,
  nowMs = Date.now(),
): LiveRateSample | null {
  const ttftMs = positiveFinite(completion?.ttftMs) ?? prev?.ttftMs ?? null
  const tickRate = positiveFinite(tick?.live_tok_per_sec)
  if (tick && tickRate != null) {
    return {
      tokPerSec: tickRate,
      measurementSource: tick.measurement_source,
      observedAtMs: tick.timestamp_ms > 0 ? tick.timestamp_ms : nowMs,
      ttftMs,
      turnKey: completion?.turnKey ?? prev?.turnKey ?? null,
    }
  }
  const fallbackRate = positiveFinite(completion?.tokPerSec)
  const turnKey = completion?.turnKey ?? null
  if (fallbackRate != null && (prev == null || (turnKey != null && turnKey !== prev.turnKey))) {
    const completionTs = positiveFinite(completion?.observedAtMs)
    return {
      tokPerSec: fallbackRate,
      measurementSource: completion?.measurementSource ?? tick?.measurement_source ?? 'exact',
      observedAtMs: completionTs ?? (tick && tick.timestamp_ms > 0 ? tick.timestamp_ms : nowMs),
      ttftMs,
      turnKey,
    }
  }
  return prev != null && ttftMs !== prev.ttftMs ? { ...prev, ttftMs } : prev
}

export function evaluateLiveRatePhase(
  sample: LiveRateSample | null,
  nowMs = Date.now(),
  activeContext?: LiveRateActiveContext | null,
): LiveRateView {
  const liveTtft = positiveFinite(activeContext?.liveTtftMs)
  if (sample && positiveFinite(sample.tokPerSec) != null) {
    const elapsed = Math.max(0, nowMs - sample.observedAtMs)
    if (elapsed <= LIVE_RATE_ACTIVE_MS) {
      return {
        phase: 'active',
        tokPerSec: sample.tokPerSec,
        measurementSource: sample.measurementSource,
        ttftMs: liveTtft ?? sample.ttftMs,
        nextTransitionMs: LIVE_RATE_ACTIVE_MS - elapsed + 1,
      }
    }
    if (activeContext?.active) {
      return {
        phase: 'streaming',
        tokPerSec: null,
        measurementSource: 'exact',
        ttftMs: liveTtft ?? null,
        nextTransitionMs: null,
        activePhase: activeContext.phase ?? 'streaming',
      }
    }
    if (elapsed <= LIVE_RATE_TAIL_MS) {
      return {
        phase: 'tail',
        tokPerSec: sample.tokPerSec,
        measurementSource: sample.measurementSource,
        ttftMs: sample.ttftMs,
        nextTransitionMs: LIVE_RATE_TAIL_MS - elapsed + 1,
      }
    }
    return {
      phase: 'idle',
      tokPerSec: null,
      measurementSource: sample.measurementSource,
      ttftMs: null,
      nextTransitionMs: null,
    }
  }
  if (activeContext?.active) {
    return {
      phase: 'streaming',
      tokPerSec: null,
      measurementSource: 'exact',
      ttftMs: liveTtft ?? null,
      nextTransitionMs: null,
      activePhase: activeContext.phase ?? 'streaming',
    }
  }
  return {
    phase: 'idle',
    tokPerSec: null,
    measurementSource: 'exact',
    ttftMs: null,
    nextTransitionMs: null,
  }
}

export function formatLiveRateText(
  view: LiveRateView,
  idleLabel: string,
  streamingLabels?: { streaming?: string; thinking?: string },
): string {
  if (view.phase === 'streaming') {
    if (view.activePhase === 'thinking' && streamingLabels?.thinking) {
      return streamingLabels.thinking
    }
    return streamingLabels?.streaming ?? idleLabel
  }
  if (view.phase === 'idle' || view.tokPerSec == null) return idleLabel
  return `${view.measurementSource === 'estimated' ? '~' : ''}${view.tokPerSec.toFixed(1)} tok/s`
}

export const formatLiveTtftMs = (ttftMs: number | null): string | null => {
  const valid = positiveFinite(ttftMs)
  return valid != null ? `${Math.round(valid)}ms` : null
}
