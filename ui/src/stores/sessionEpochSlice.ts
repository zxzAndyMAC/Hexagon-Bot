// V38-DELTA-UI-EPOCH: Session-bucketed context epoch state, §1.6 compat types, UUIDv7, race guards & 4-event dispatch.
import type {
  BotContextEpochSummary, BotContextUsageEntry, BotId, CanonicalSessionSnapshot, CommandResponse, EpochCapsuleDigest,
  EpochCapsuleView, EpochInheritMode, EpochManageAction, EpochRotationPolicy, EpochRotationScope, EpochTriggerSource,
  ProtocolError, SafeU64, SessionId, StreamDeltaEvent, TimelineEntry, UuidV7,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { getSteeredTurnId } from '@/lib/timelineEntryFlags'
import {
  getEpochCapsule, getEpochPolicy, listContextEpochs, manageContextEpoch, normalizeProtocolError,
  rotateContextEpoch, setEpochPolicy, undoEpochRotation, updateEpochCapsule, type HexClient,
} from '@/transport/client'
import { loadFullSessionSnapshot } from './sessionSnapshotLoader'
import { upsertSnapshotWithLru } from './streamDeltaCoalescer'

/** §1.6 dual-compat types (`compaction_limit` / `compaction_count`, 0 edits to bindings.ts). */
export type EpochRotationPolicyCompat = EpochRotationPolicy & { compaction_limit?: number | null }
export type BotContextEpochSummaryCompat = BotContextEpochSummary & { compaction_count?: number }
/** Canonical lowercase RFC 9562 UUIDv7 matcher aligned with `hex-desktop::approval::v7`. */
export const UUID_V7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
export function generateUuidV7(): UuidV7 {
  const b = new Uint8Array(16); const ms = Date.now()
  b[0] = Math.floor(ms / 0x10000000000) & 0xff; b[1] = Math.floor(ms / 0x100000000) & 0xff
  b[2] = (ms >>> 24) & 0xff; b[3] = (ms >>> 16) & 0xff; b[4] = (ms >>> 8) & 0xff; b[5] = ms & 0xff
  if (typeof globalThis.crypto?.getRandomValues === 'function') globalThis.crypto.getRandomValues(b.subarray(6))
  else for (let i = 6; i < 16; i += 1) b[i] = Math.floor(Math.random() * 256)
  b[6] = (b[6] & 0x0f) | 0x70; b[8] = (b[8] & 0x3f) | 0x80
  const h = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('')
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`
}
/** Factory default (§1.6): compaction >= 3 times primary trigger; % & turn limits opt-in. */
export const DEFAULT_EPOCH_POLICY: EpochRotationPolicyCompat = Object.freeze({
  compaction_limit: 3, threshold_pct: null, turn_limit: null, milestone_remind: true, action: 'remind', default_inherit_mode: 'handoff_capsule',
})
/** Serde anti-rebound serializer: ALWAYS emits explicit `null` for disabled limits (never `undefined`/omitted). */
export function serializeEpochPolicyForWire(raw: EpochRotationPolicyCompat): EpochRotationPolicyCompat {
  return {
    compaction_limit: raw.compaction_limit == null ? null : Math.min(20, Math.max(1, Math.round(raw.compaction_limit))),
    threshold_pct: raw.threshold_pct == null ? null : Math.min(90, Math.max(50, Math.round(raw.threshold_pct))),
    turn_limit: raw.turn_limit == null ? null : Math.min(500, Math.max(1, Math.round(raw.turn_limit))),
    milestone_remind: raw.milestone_remind ?? true, action: raw.action ?? 'remind', default_inherit_mode: raw.default_inherit_mode ?? 'handoff_capsule',
  }
}
export function normalizeEpochPolicyCompat(raw?: EpochRotationPolicyCompat | null): EpochRotationPolicyCompat {
  if (!raw) return { ...DEFAULT_EPOCH_POLICY }
  return serializeEpochPolicyForWire({
    ...raw, compaction_limit: raw.compaction_limit !== undefined ? raw.compaction_limit : DEFAULT_EPOCH_POLICY.compaction_limit,
    threshold_pct: raw.threshold_pct !== undefined ? raw.threshold_pct : null,
  })
}
/** Type-safe read-only extractor: returns positive compaction count ONLY for real compaction reminders (B2). */
export function readReminderCompactionCount(delta: Extract<StreamDeltaEvent, { kind: 'epoch_reminder_suggested' }>): number | null {
  const rec: Readonly<Record<string, unknown>> = delta; const reason = delta.reason ?? ''
  const isNonCompaction = /threshold|usage|turn|milestone|cache|idle/i.test(reason)
  if (typeof rec.compaction_count === 'number' && Number.isFinite(rec.compaction_count)) {
    const n = Math.floor(rec.compaction_count)
    return n > 0 && (/compaction/i.test(reason) || !isNonCompaction) ? n : null
  }
  const m = /compaction(?:_limit|_count)?[:=\s]+(\d+)/i.exec(reason)
  return m && Number(m[1]) > 0 ? Number(m[1]) : null
}

export interface ContextEpochReminderBanner { sessionId: SessionId; botIds: BotId[]; usedPct: number; reason: string; seq: SafeU64; compactionCount: number | null }
export interface ContextEpochConfirmBanner {
  sessionId: SessionId; proposalId: string; scope: EpochRotationScope; inheritMode: EpochInheritMode
  focusHint: string | null; carryOverPrompt: string | null; confidenceBps: number; reason: string; seq: SafeU64
  rawUserMessage?: string | null; pendingGlobalPolicy?: EpochRotationPolicyCompat | null; agentBotId?: BotId | null
}
export interface ContextEpochPendingTransition { kind: 'summarizing' | 'queued_fail_closed'; startedAtMs: number }
export interface SessionContextEpochBucket {
  roomBoundarySeq: SafeU64; contextEpochs: BotContextEpochSummaryCompat[]; memberUsage: BotContextUsageEntry[]
  capsulesById: Record<string, EpochCapsuleView>; policyEffective: EpochRotationPolicyCompat | null
  policyRoomOverride: EpochRotationPolicyCompat | null; loading: boolean; busy: boolean
  pendingTransition: ContextEpochPendingTransition | null; reminderBanner: ContextEpochReminderBanner | null
  confirmProposal: ContextEpochConfirmBanner | null; expandedRotationIds: Record<string, boolean>
  snoozedUntilPct: number | null; snoozedUntilCompaction: number | null; drawerOpen: boolean
}

const createEmptyBucket = (): SessionContextEpochBucket => ({
  roomBoundarySeq: 0, contextEpochs: [], memberUsage: [], capsulesById: {}, policyEffective: null, policyRoomOverride: null,
  loading: false, busy: false, pendingTransition: null, reminderBanner: null, confirmProposal: null,
  expandedRotationIds: {}, snoozedUntilPct: null, snoozedUntilCompaction: null, drawerOpen: false,
})

/** Frozen singleton so Zustand selectors never allocate fresh objects on cache miss. */
export const EMPTY_SESSION_EPOCH_BUCKET: SessionContextEpochBucket = Object.freeze({
  roomBoundarySeq: 0, contextEpochs: Object.freeze([]) as unknown as BotContextEpochSummaryCompat[],
  memberUsage: Object.freeze([]) as unknown as BotContextUsageEntry[], capsulesById: Object.freeze({}),
  policyEffective: null, policyRoomOverride: null, loading: false, busy: false, pendingTransition: null,
  reminderBanner: null, confirmProposal: null, expandedRotationIds: Object.freeze({}), snoozedUntilPct: null, snoozedUntilCompaction: null, drawerOpen: false,
})

export const selectSessionContextEpochBucket = (bySession: Record<string, SessionContextEpochBucket>, sessionId: SessionId | null | undefined): SessionContextEpochBucket =>
  (sessionId ? bySession[sessionId] ?? EMPTY_SESSION_EPOCH_BUCKET : EMPTY_SESSION_EPOCH_BUCKET)

export interface RotateContextEpochInput {
  sessionId: SessionId; scope: EpochRotationScope; inheritMode?: EpochInheritMode
  focusHint?: string | null; triggerSource?: EpochTriggerSource; carryOverPrompt?: string | null
}
export interface UndoContextEpochOutcome { ok: boolean; unavailableHasNewMessages?: boolean; error?: ProtocolError }

export interface SessionEpochSlice {
  contextEpochsBySession: Record<string, SessionContextEpochBucket>; globalContextEpochPolicy: EpochRotationPolicyCompat; contextPopoverRequestSeq: number
  refreshContextEpochs: (sessionId: SessionId, includeArchived?: boolean) => Promise<BotContextEpochSummaryCompat[]>
  fetchEpochCapsule: (sessionId: SessionId, capsuleId: UuidV7) => Promise<EpochCapsuleView | null>
  refreshContextEpochPolicy: (sessionId?: SessionId | null) => Promise<EpochRotationPolicyCompat | null>
  rotateContextEpoch: (input: RotateContextEpochInput) => Promise<Extract<CommandResponse, { op: 'context_epoch_rotated' }> | null>
  undoEpochRotation: (sessionId: SessionId, rotationId: UuidV7) => Promise<UndoContextEpochOutcome>
  updateEpochCapsule: (sessionId: SessionId, capsuleId: UuidV7, expectedRevision: SafeU64, digest: EpochCapsuleDigest) => Promise<EpochCapsuleView | null>
  setContextEpochPolicy: (sessionId: SessionId | null, policy: EpochRotationPolicyCompat, opts?: { restoreGlobalDefault?: boolean }) => Promise<boolean>
  manageContextEpoch: (sessionId: SessionId, contextEpochId: UuidV7, action: EpochManageAction) => Promise<boolean>
  toggleContextEpochSegmentExpanded: (sessionId: SessionId, rotationId: string, forceExpanded?: boolean) => void
  expandContextEpochForSeq: (sessionId: SessionId, targetSeq: SafeU64) => void
  setContextEpochDrawerOpen: (sessionId: SessionId, open: boolean) => void
  requestContextPopoverOpen: () => void
  dismissContextEpochBanner: (sessionId: SessionId, kind: 'reminder' | 'confirm', opts?: { snooze?: boolean }) => void
  cancelPendingContextEpochTransition: (sessionId: SessionId) => void
  setLocalContextEpochConfirmProposal: (sessionId: SessionId, proposal: ContextEpochConfirmBanner | null) => void
  applyContextEpochStreamDelta: (delta: StreamDeltaEvent) => void
  resetContextEpochState: () => void
}

/**
 * Scans backward through timeline entries to locate the latest `user_message` in the active
 * context epoch, stopping immediately at any non-reverted `context_epoch_divider` so stale
 * errors or retry affordances from sealed epochs never leak into a fresh epoch (INV-V43-14).
 */
export function findLastUserIndexInActiveEpoch(entries: readonly TimelineEntry[] | undefined): number {
  if (!entries || entries.length === 0) return -1
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const k = entries[i].kind
    if (k.kind === 'context_epoch_divider' && k.undo_state !== 'reverted') return -1
    if (k.kind === 'user_message' && getSteeredTurnId(k) == null) return i
  }
  return -1
}

export interface SessionEpochSliceHost extends SessionEpochSlice {
  client: HexClient; activeSessionId: SessionId | null; snapshots: Record<SessionId, CanonicalSessionSnapshot>
  sessionErrors: Record<SessionId, unknown>
  draftsBySession?: Record<SessionId, string>
  onSessionDraftSendAccepted?: (sessionId: SessionId, opts?: { forceClearServerDraft?: boolean }) => void
  pushToast: (t: { tone: 'info' | 'ok' | 'err'; text: string; code?: string }) => number
}

const applySnoozeFields = (b: SessionContextEpochBucket, snooze: boolean) => {
  if (!snooze || !b.reminderBanner) return { reminderBanner: null }
  const isComp = b.reminderBanner.compactionCount != null
  return { reminderBanner: null, snoozedUntilPct: !isComp ? Math.min(95, b.reminderBanner.usedPct + 10) : b.snoozedUntilPct, snoozedUntilCompaction: isComp ? b.reminderBanner.compactionCount! + 1 : b.snoozedUntilCompaction }
}

export function createSessionEpochSlice<T extends SessionEpochSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void, get: () => T,
): SessionEpochSlice {
  const reqSeq = new Map<string, number>(); const busySessions = new Set<string>()
  const bump = (k: string): number => { const n = (reqSeq.get(k) ?? 0) + 1; reqSeq.set(k, n); return n }
  const isFresh = (k: string, s: number, c: HexClient): boolean => get().client === c && reqSeq.get(k) === s
  const patchBucket = (sid: SessionId, fn: (b: SessionContextEpochBucket) => SessionContextEpochBucket) =>
    set((s) => ({ contextEpochsBySession: { ...s.contextEpochsBySession, [sid]: fn(s.contextEpochsBySession[sid] ?? createEmptyBucket()) } }) as Partial<T>)
  const clearSessionErrorFor = (sid: SessionId) => {
    if (!get().sessionErrors[sid]) return
    set((s) => {
      if (!s.sessionErrors[sid]) return {} as Partial<T>
      const next = { ...s.sessionErrors }
      delete next[sid]
      return { sessionErrors: next } as Partial<T>
    })
  }
  const syncSnap = async (c: HexClient, sid: SessionId) => {
    const key = `snap:${sid}`; const seq = bump(key)
    const snap = await loadFullSessionSnapshot(c, sid, { isStale: () => !isFresh(key, seq, c) }).catch(() => null)
    if (snap && isFresh(key, seq, c)) {
      set((s) => ({
        snapshots: upsertSnapshotWithLru(s.snapshots, sid, snap, [s.activeSessionId, sid]),
      }) as Partial<T>)
    }
  }

  return {
    contextEpochsBySession: {}, globalContextEpochPolicy: { ...DEFAULT_EPOCH_POLICY }, contextPopoverRequestSeq: 0,

    refreshContextEpochs: async (sessionId, includeArchived = true) => {
      const client = get().client; const key = `list:${sessionId}`; const seq = bump(key)
      patchBucket(sessionId, (b) => ({ ...b, loading: true }))
      try {
        const res = await listContextEpochs(client, sessionId, includeArchived)
        if (!isFresh(key, seq, client)) return []
        const list = res.epochs as BotContextEpochSummaryCompat[]
        patchBucket(sessionId, (b) => ({ ...b, roomBoundarySeq: res.room_boundary_seq, contextEpochs: list, memberUsage: res.member_usage, loading: false }))
        return list
      } catch { if (isFresh(key, seq, client)) patchBucket(sessionId, (b) => ({ ...b, loading: false })); return [] }
    },

    fetchEpochCapsule: async (sessionId, capsuleId) => {
      const client = get().client; const key = `cap:${sessionId}:${capsuleId}`; const seq = bump(key)
      try {
        const capsule = await getEpochCapsule(client, sessionId, capsuleId)
        if (!isFresh(key, seq, client)) return null
        patchBucket(sessionId, (b) => ({ ...b, capsulesById: { ...b.capsulesById, [capsuleId]: capsule } }))
        return capsule
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      }
    },

    refreshContextEpochPolicy: async (sessionId = null) => {
      const client = get().client; const key = `pol:${sessionId ?? '__global__'}`; const seq = bump(key)
      try {
        const res = await getEpochPolicy(client, sessionId)
        if (!isFresh(key, seq, client)) return null
        const globalPol = normalizeEpochPolicyCompat(res.global_default as EpochRotationPolicyCompat)
        const effPol = normalizeEpochPolicyCompat(res.effective as EpochRotationPolicyCompat)
        const roomPol = res.room_override ? normalizeEpochPolicyCompat(res.room_override as EpochRotationPolicyCompat) : null
        set({ globalContextEpochPolicy: globalPol } as Partial<T>)
        if (sessionId) patchBucket(sessionId, (b) => ({ ...b, policyEffective: effPol, policyRoomOverride: roomPol }))
        return effPol
      } catch { return null }
    },

    rotateContextEpoch: async ({ sessionId, scope, inheritMode = 'handoff_capsule', focusHint = null, triggerSource = 'manual_ui', carryOverPrompt = null }) => {
      if (busySessions.has(sessionId)) return null; busySessions.add(sessionId)
      const client = get().client; const key = `rot:${sessionId}`; const seq = bump(key)
      patchBucket(sessionId, (b) => ({ ...b, busy: true, pendingTransition: { kind: 'summarizing', startedAtMs: Date.now() } }))
      try {
        const res = await rotateContextEpoch(client, { command_id: generateUuidV7(), session_id: sessionId, scope, inherit_mode: inheritMode, focus_hint: focusHint, trigger_source: triggerSource, carry_over_prompt: carryOverPrompt })
        if (!isFresh(key, seq, client)) return null
        clearSessionErrorFor(sessionId)
        patchBucket(sessionId, (b) => ({ ...b, busy: false, pendingTransition: null, reminderBanner: null, confirmProposal: null, snoozedUntilCompaction: null, snoozedUntilPct: null }))
        if (!carryOverPrompt && (get().draftsBySession?.[sessionId] ?? '').length === 0) {
          get().onSessionDraftSendAccepted?.(sessionId, { forceClearServerDraft: true })
        }
        await Promise.all([syncSnap(client, sessionId), get().refreshContextEpochs(sessionId, true)])
        return res
      } catch (err) {
        if (isFresh(key, seq, client)) {
          const pErr = normalizeProtocolError(err)
          if (pErr.code === 'unknown_side_effect_in_flight') patchBucket(sessionId, (b) => ({ ...b, busy: false, pendingTransition: { kind: 'queued_fail_closed', startedAtMs: Date.now() } }))
          else { patchBucket(sessionId, (b) => ({ ...b, busy: false, pendingTransition: null })); get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pErr), code: pErr.code }) }
        }
        return null
      } finally { busySessions.delete(sessionId) }
    },

    undoEpochRotation: async (sessionId, rotationId) => {
      if (busySessions.has(sessionId)) return { ok: false }; busySessions.add(sessionId)
      const client = get().client; const key = `undo:${sessionId}`; const seq = bump(key)
      patchBucket(sessionId, (b) => ({ ...b, busy: true }))
      try {
        await undoEpochRotation(client, { command_id: generateUuidV7(), session_id: sessionId, rotation_id: rotationId })
        if (!isFresh(key, seq, client)) return { ok: false }
        patchBucket(sessionId, (b) => ({ ...b, busy: false }))
        await Promise.all([syncSnap(client, sessionId), get().refreshContextEpochs(sessionId, true)])
        return { ok: true }
      } catch (err) {
        const pErr = normalizeProtocolError(err)
        if (isFresh(key, seq, client)) { patchBucket(sessionId, (b) => ({ ...b, busy: false })); await syncSnap(client, sessionId) }
        const hasNew = pErr.code === 'conflict' || /UnavailableHasNewMessages/i.test(pErr.message)
        if (!hasNew && get().client === client) get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pErr), code: pErr.code })
        return { ok: false, unavailableHasNewMessages: hasNew, error: pErr }
      } finally { busySessions.delete(sessionId) }
    },

    updateEpochCapsule: async (sessionId, capsuleId, expectedRevision, digest) => {
      if (busySessions.has(sessionId)) return null; busySessions.add(sessionId)
      const client = get().client; const key = `capupd:${sessionId}:${capsuleId}`; const seq = bump(key)
      patchBucket(sessionId, (b) => ({ ...b, busy: true }))
      try {
        const updated = await updateEpochCapsule(client, { session_id: sessionId, capsule_id: capsuleId, expected_revision: expectedRevision, digest })
        if (!isFresh(key, seq, client)) return null
        patchBucket(sessionId, (b) => ({ ...b, busy: false, capsulesById: { ...b.capsulesById, [capsuleId]: updated } }))
        get().pushToast({ tone: 'ok', text: i18n.t('contextSegment.summaryUpdatedToast') })
        return updated
      } catch (err) {
        if (isFresh(key, seq, client)) {
          patchBucket(sessionId, (b) => ({ ...b, busy: false }))
          const pe = normalizeProtocolError(err)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally { busySessions.delete(sessionId) }
    },

    setContextEpochPolicy: async (sessionId, policy, opts) => {
      const lockKey = sessionId ?? '__global__'; if (busySessions.has(lockKey)) return false; busySessions.add(lockKey)
      const client = get().client; const key = `setpol:${lockKey}`; const seq = bump(key); const wirePolicy = serializeEpochPolicyForWire(policy)
      if (sessionId) patchBucket(sessionId, (b) => ({ ...b, busy: true }))
      try {
        const res = await setEpochPolicy(client, { session_id: sessionId, policy: wirePolicy })
        if (!isFresh(key, seq, client)) return false
        const saved = serializeEpochPolicyForWire({ ...(res.policy as EpochRotationPolicyCompat), compaction_limit: wirePolicy.compaction_limit, threshold_pct: wirePolicy.threshold_pct })
        if (sessionId == null) set({ globalContextEpochPolicy: saved } as Partial<T>)
        else patchBucket(sessionId, (b) => ({ ...b, busy: false, policyEffective: saved, policyRoomOverride: opts?.restoreGlobalDefault ? null : saved }))
        return true
      } catch (err) {
        if (isFresh(key, seq, client)) {
          if (sessionId) patchBucket(sessionId, (b) => ({ ...b, busy: false }))
          const pe = normalizeProtocolError(err)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return false
      } finally { busySessions.delete(lockKey) }
    },

    manageContextEpoch: async (sessionId, contextEpochId, action) => {
      if (busySessions.has(sessionId)) return false; busySessions.add(sessionId)
      const client = get().client; const key = `mgr:${sessionId}`; const seq = bump(key)
      patchBucket(sessionId, (b) => ({ ...b, busy: true }))
      try {
        await manageContextEpoch(client, { session_id: sessionId, context_epoch_id: contextEpochId, action })
        if (!isFresh(key, seq, client)) return false
        patchBucket(sessionId, (b) => ({ ...b, busy: false, ...(action.kind === 'snooze_reminder' ? applySnoozeFields(b, true) : {}) }))
        await get().refreshContextEpochs(sessionId, true)
        return true
      } catch (err) {
        if (isFresh(key, seq, client)) {
          patchBucket(sessionId, (b) => ({ ...b, busy: false }))
          const pe = normalizeProtocolError(err)
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return false
      } finally { busySessions.delete(sessionId) }
    },

    toggleContextEpochSegmentExpanded: (sessionId, rotationId, forceExpanded) =>
      patchBucket(sessionId, (b) => ({ ...b, expandedRotationIds: { ...b.expandedRotationIds, [rotationId]: forceExpanded ?? !b.expandedRotationIds[rotationId] } })),
    expandContextEpochForSeq: (sessionId, targetSeq) => {
      const divider = (get().snapshots[sessionId]?.entries ?? []).find((e) => e.kind.kind === 'context_epoch_divider' && e.kind.undo_state !== 'reverted' && e.seq > targetSeq)
      if (divider && divider.kind.kind === 'context_epoch_divider') get().toggleContextEpochSegmentExpanded(sessionId, divider.kind.rotation_id, true)
    },
    setContextEpochDrawerOpen: (sessionId, open) => patchBucket(sessionId, (b) => ({ ...b, drawerOpen: open })),
    requestContextPopoverOpen: () => set((s) => ({ contextPopoverRequestSeq: s.contextPopoverRequestSeq + 1 }) as Partial<T>),
    dismissContextEpochBanner: (sessionId, kind, opts) => {
      const activeItem = get().contextEpochsBySession[sessionId]?.contextEpochs.find((x) => x.status === 'active')
      patchBucket(sessionId, (b) => (kind === 'confirm' ? { ...b, confirmProposal: null } : { ...b, ...applySnoozeFields(b, Boolean(opts?.snooze)) }))
      if (kind === 'reminder' && opts?.snooze && activeItem) void get().manageContextEpoch(sessionId, activeItem.context_epoch_id, { kind: 'snooze_reminder' })
    },
    cancelPendingContextEpochTransition: (sessionId) => patchBucket(sessionId, (b) => ({ ...b, pendingTransition: null })),
    setLocalContextEpochConfirmProposal: (sessionId, proposal) => patchBucket(sessionId, (b) => ({ ...b, confirmProposal: proposal })),

    applyContextEpochStreamDelta: (delta) => {
      const client = get().client
      if (delta.kind === 'context_epoch_rotated') {
        clearSessionErrorFor(delta.session_id)
        patchBucket(delta.session_id, (b) => ({ ...b, pendingTransition: null, reminderBanner: null, confirmProposal: null, snoozedUntilCompaction: null, snoozedUntilPct: null }))
        if ((get().draftsBySession?.[delta.session_id] ?? '').length === 0) {
          get().onSessionDraftSendAccepted?.(delta.session_id, { forceClearServerDraft: true })
        }
        void get().refreshContextEpochs(delta.session_id, true); void syncSnap(client, delta.session_id)
      } else if (delta.kind === 'context_epoch_reverted') {
        void get().refreshContextEpochs(delta.session_id, true); void syncSnap(client, delta.session_id)
      } else if (delta.kind === 'epoch_reminder_suggested') {
        const reason = delta.reason ?? 'compaction_limit'; const compactionCount = readReminderCompactionCount(delta)
        patchBucket(delta.session_id, (b) => {
          if (compactionCount != null && b.snoozedUntilCompaction != null && compactionCount < b.snoozedUntilCompaction) return b
          if (compactionCount == null && b.snoozedUntilPct != null && delta.used_pct < b.snoozedUntilPct && !/milestone|cache|idle/i.test(reason)) return b
          return { ...b, reminderBanner: { sessionId: delta.session_id, botIds: delta.bot_ids ?? [], usedPct: delta.used_pct, reason, seq: delta.seq, compactionCount } }
        })
      } else if (delta.kind === 'rotation_confirm_suggested') {
        patchBucket(delta.session_id, (b) => ({
          ...b, confirmProposal: {
            sessionId: delta.session_id, proposalId: delta.proposal_id, scope: delta.scope, inheritMode: delta.inherit_mode ?? 'handoff_capsule',
            focusHint: delta.focus_hint ?? null, carryOverPrompt: delta.carry_over_prompt ?? null, confidenceBps: delta.confidence_bps, reason: delta.reason ?? '', seq: delta.seq,
          },
        }))
      }
    },

    resetContextEpochState: () => { reqSeq.clear(); busySessions.clear(); set({ contextEpochsBySession: {}, globalContextEpochPolicy: { ...DEFAULT_EPOCH_POLICY } } as Partial<T>) },
  }
}
