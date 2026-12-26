// Wave P1-6A (`INV-P1BC-12`): Five-state connection supervisor aligned 1:1 with
// `crates/hex-core/src/connection_supervisor.rs`.
//
// Invariants:
// - Full-jitter exponential backoff strictly bounded in `150ms .. 30_000ms`.
// - Strictly higher `wake_epoch` immediately resets backoff and enters `wake_racing` (`150ms` window).
// - Single-flight reconnect tickets prevent concurrent reconnect storms.
// - Reconnect outcomes affect stream subscriptions ONLY; NEVER silently replays unconfirmed writes.
import type { SafeU64 } from '@hexagon/protocol-ts'

export const MIN_BACKOFF_MS = 150
export const MAX_BACKOFF_MS = 30_000
export const WAKE_RACE_WINDOW_MS = 150

export type ConnectionSupervisorState =
  | { kind: 'connected'; epoch: SafeU64 }
  | { kind: 'sleeping' }
  | { kind: 'wake_racing'; wake_epoch: number; deadline_ms: number }
  | { kind: 'backoff_wait'; attempt: number; next_delay_ms: number }
  | { kind: 'stopped' }

export type ReconnectAction = 'resume_from_last_seq' | 'resync_snapshot' | 'retry'

export interface ReconnectTicket {
  readonly sequence: number
}

export interface SystemWakeEventPayload {
  wake_epoch: number
}

export interface ConnectionRecoverySummary {
  trigger: 'daemon_instance_epoch_changed' | 'backend_unavailable' | 'system_wake' | 'resync_required'
  resumedFromLastSeq: boolean
  previousEpoch: SafeU64 | null
  daemonInstanceEpoch: SafeU64 | null
  downtimeMs: number
  wakeEpoch: number | null
  hadUnconfirmedWriteInFlight: boolean
  unconfirmedWriteCount: number
  recoveredAtMs: number
}

export interface ConnectionSupervisorOptions {
  clock?: () => number
  rng?: () => number
}

/**
 * Full-jitter exponential backoff strictly in `[150, min(30_000, 150 * 2^min(attempt, 8))]`.
 * Mirrors `hex_core::connection_supervisor::backoff_ms`.
 */
export function computeFullJitterBackoffMs(attempt: number, rng: () => number = Math.random): number {
  const clampedAttempt = Math.min(Math.max(0, Math.floor(attempt)), 8)
  const cap = Math.min(MAX_BACKOFF_MS, MIN_BACKOFF_MS * (1 << clampedAttempt))
  const span = cap - MIN_BACKOFF_MS + 1
  const raw = rng()
  const unit = Number.isFinite(raw) ? Math.min(Math.max(raw, 0), 0.999999999999) : 0
  return MIN_BACKOFF_MS + Math.floor(unit * span)
}

export class ConnectionSupervisor {
  private _state: ConnectionSupervisorState
  private _daemonEpoch: SafeU64 | null
  private _wakeEpoch = 0
  private _dueMs = 0
  private _sequence = 0
  private _inFlight = false
  private readonly clock: () => number
  private readonly rng: () => number

  constructor(initialEpoch: SafeU64 | null = null, options: ConnectionSupervisorOptions = {}) {
    this.clock = options.clock ?? (() => Date.now())
    this.rng = options.rng ?? Math.random
    this._daemonEpoch = initialEpoch
    this._state = { kind: 'connected', epoch: initialEpoch ?? 0 }
  }

  state(): ConnectionSupervisorState {
    return this._state
  }

  daemonEpoch(): SafeU64 | null {
    return this._daemonEpoch
  }

  wakeEpoch(): number {
    return this._wakeEpoch
  }

  dueMs(): number {
    return this._dueMs
  }

  isInFlight(): boolean {
    return this._inFlight
  }

  setConnectedEpoch(epoch: SafeU64): void {
    if (this._state.kind === 'stopped') return
    this._daemonEpoch = epoch
    if (this._state.kind === 'connected') {
      this._state = { kind: 'connected', epoch }
    }
  }

  private enterBackoff(attempt: number, nowMs: number): void {
    const nextDelayMs = computeFullJitterBackoffMs(attempt, this.rng)
    this._dueMs = nowMs + nextDelayMs
    this._state = {
      kind: 'backoff_wait',
      attempt,
      next_delay_ms: nextDelayMs,
    }
  }

  disconnected(nowMs: number = this.clock()): boolean {
    if (this._state.kind !== 'connected') {
      return false
    }
    this.enterBackoff(0, nowMs)
    return true
  }

  sleep(): void {
    if (this._state.kind !== 'stopped') {
      this._inFlight = false
      this._state = { kind: 'sleeping' }
    }
  }

  /**
   * A strictly newer `wake_epoch` interrupts any backoff wait and enters the `150ms` wake-race
   * window. An already in-flight attempt is shared (single-flight) rather than spawning a second dial.
   */
  wake(wakeEpoch: number, nowMs: number = this.clock()): boolean {
    if (
      this._state.kind === 'stopped' ||
      !Number.isSafeInteger(wakeEpoch) ||
      wakeEpoch <= this._wakeEpoch
    ) {
      return false
    }
    this._wakeEpoch = wakeEpoch
    this._dueMs = nowMs
    this._state = {
      kind: 'wake_racing',
      wake_epoch: wakeEpoch,
      deadline_ms: nowMs + WAKE_RACE_WINDOW_MS,
    }
    return true
  }

  beginAttempt(nowMs: number = this.clock()): ReconnectTicket | null {
    if (this._inFlight) {
      return null
    }
    if (this._state.kind === 'backoff_wait') {
      if (nowMs < this._dueMs) return null
    } else if (this._state.kind !== 'wake_racing') {
      return null
    }
    this._sequence += 1
    this._inFlight = true
    return { sequence: this._sequence }
  }

  finish(
    ticket: ReconnectTicket,
    daemonEpoch: SafeU64 | null,
    nowMs: number = this.clock(),
  ): ReconnectAction | null {
    if (!this._inFlight || ticket.sequence !== this._sequence) {
      return null
    }
    this._inFlight = false
    if (daemonEpoch !== null) {
      this._state = { kind: 'connected', epoch: daemonEpoch }
      const previous = this._daemonEpoch
      this._daemonEpoch = daemonEpoch
      return previous !== null && previous === daemonEpoch
        ? 'resume_from_last_seq'
        : 'resync_snapshot'
    }
    const nextAttempt = this._state.kind === 'backoff_wait' ? this._state.attempt + 1 : 0
    this.enterBackoff(nextAttempt, nowMs)
    return 'retry'
  }

  stop(): void {
    this._state = { kind: 'stopped' }
    this._inFlight = false
  }
}
