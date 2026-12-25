// Offline DemoTransport handlers for V38-DELTA-UI-EPOCH (§1.6 compaction_limit/compaction_count + snooze +1).
import type {
  Bot, BotContextUsageEntry, BotId, CanonicalSessionSnapshot, CommandRequest, CommandResponse, EpochCapsuleView,
  EpochInheritMode, EpochRotationScope, Group, QueryRequest, QueryResponse, SafeU64, SessionId, SlashCommandEntry,
  StreamDeltaEvent, StreamPayload, StreamTopic, TimelineEntry, UuidV7,
} from '@hexagon/protocol-ts'
import { DEFAULT_EPOCH_POLICY, UUID_V7_RE, serializeEpochPolicyForWire, type BotContextEpochSummaryCompat, type EpochRotationPolicyCompat } from '@/stores/sessionEpochSlice'
import { ProtocolErrorException } from './client'
import { sha256HexBytes } from './demoAdeP0Handlers'

interface StoredRotation {
  rotationId: UuidV7; sessionId: SessionId; dividerSeq: SafeU64; scope: EpochRotationScope
  prevEpochIds: UuidV7[]; nextEpochIds: UuidV7[]; tokensBefore: SafeU64 | null; reverted: boolean
}
export interface DemoContextEpochState {
  globalPolicy: EpochRotationPolicyCompat; roomOverrides: Map<SessionId, EpochRotationPolicyCompat>
  roomBoundaryBySession: Map<SessionId, SafeU64>; contextEpochsBySession: Map<SessionId, BotContextEpochSummaryCompat[]>
  capsulesById: Map<string, EpochCapsuleView>; rotationsById: Map<string, StoredRotation>
  snoozedUntilCompaction: Map<SessionId, number>; counter: number
}
export interface DemoContextEpochContext {
  state: DemoContextEpochState; sessions: Map<SessionId, CanonicalSessionSnapshot>; bots: Bot[]; groups: Group[]
  nowMs: () => SafeU64; nextStreamSeq: () => SafeU64
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
}

const demoUuidV7 = (c: number): UuidV7 => `01950000-0000-7000-8000-${String(c).padStart(12, '0')}`
const demoSha256 = (s: string): string => sha256HexBytes(new TextEncoder().encode(s))
function fail(code: 'not_found' | 'conflict' | 'validation_failed', message: string): never {
  throw new ProtocolErrorException({ code, message, retryable: code === 'conflict', recovery_action: { kind: 'none' } })
}

export function createDemoContextEpochState(): DemoContextEpochState {
  return {
    globalPolicy: { ...DEFAULT_EPOCH_POLICY }, roomOverrides: new Map(), roomBoundaryBySession: new Map(),
    contextEpochsBySession: new Map(), capsulesById: new Map(), rotationsById: new Map(), snoozedUntilCompaction: new Map(), counter: 1,
  }
}

export function mergeDemoEpochBuiltinSlashCommands(commands: SlashCommandEntry[]): SlashCommandEntry[] {
  const byCmd = new Map(commands.map((c) => [c.command, c]))
  const required: SlashCommandEntry[] = [
    { command: '/new', source: 'builtin', description: 'Start a fresh context segment in place (smart handoff)', argument_hint: '[clean|memory|@member|focus]', content_digest: demoSha256('builtin:v38:new'), min_autonomy: 'l0' },
    { command: '/clear', source: 'builtin', description: 'Clear draft or start a fresh context segment with undo', argument_hint: null, content_digest: demoSha256('builtin:v38:clear'), min_autonomy: 'l0' },
    { command: '/compact', source: 'builtin', description: 'Compact conversation context to free working window tokens', argument_hint: '[focus hint]', content_digest: demoSha256('builtin:v38:compact'), min_autonomy: 'l0' },
    { command: '/model', source: 'builtin', description: 'Open model picker for the active conversation', argument_hint: null, content_digest: demoSha256('builtin:v38:model'), min_autonomy: 'l0' },
    { command: '/epochs', source: 'builtin', description: 'Open the conversation segment history drawer', argument_hint: null, content_digest: demoSha256('builtin:v38:epochs'), min_autonomy: 'l0' },
  ]
  for (const entry of required) byCmd.set(entry.command, entry)
  const all = [...byCmd.values()]
  return [...all.filter((c) => c.source === 'builtin'), ...all.filter((c) => c.source !== 'builtin')]
}

function memberBotIds(ctx: DemoContextEpochContext, snap: CanonicalSessionSnapshot): BotId[] {
  const t = snap.summary.target
  if (t.kind === 'direct_bot') return [t.bot_id]
  const g = ctx.groups.find((x) => x.group_id === t.group_id)
  return g && g.member_bot_ids.length > 0 ? [...g.member_bot_ids] : [ctx.bots[0]?.bot_id ?? 'bot-architect']
}

function ensureContextEpochs(ctx: DemoContextEpochContext, snap: CanonicalSessionSnapshot): BotContextEpochSummaryCompat[] {
  const existing = ctx.state.contextEpochsBySession.get(snap.summary.session_id)
  if (existing && existing.length > 0) return existing
  const initial: BotContextEpochSummaryCompat[] = memberBotIds(ctx, snap).map((botId) => ({
    context_epoch_id: demoUuidV7(++ctx.state.counter), session_id: snap.summary.session_id, bot_id: botId,
    epoch_no: 1, rotation_id: null, parent_context_epoch_id: null, boundary_seq: 0, inherit_mode: 'handoff_capsule',
    capsule_id: null, inject_memory: true, status: 'active', title: snap.summary.title, archived_in_ui: false,
    created_at_ms: snap.summary.updated_at_ms, compaction_count: 0,
  }))
  ctx.state.contextEpochsBySession.set(snap.summary.session_id, initial)
  return initial
}

function buildUsage(ctx: DemoContextEpochContext, snap: CanonicalSessionSnapshot, list: BotContextEpochSummaryCompat[]): BotContextUsageEntry[] {
  const members = memberBotIds(ctx, snap); const baseUsed = snap.context_usage?.used_tokens ?? 144_000; const baseWin = snap.context_usage?.window_tokens ?? 200_000
  return members.map((botId, idx) => {
    const active = list.find((x) => x.bot_id === botId && x.status === 'active') ?? list[0]
    const activeNo = active?.epoch_no ?? 1
    const factor = members.length > 1 ? (idx === 0 ? 1 : idx === 1 ? 0.56 : 0.92) : 1
    const used = activeNo > 1 ? Math.min(baseUsed, Math.round(baseWin * 0.08)) : Math.min(baseWin, Math.round(baseUsed * factor))
    return {
      bot_id: botId, context_epoch_id: active?.context_epoch_id ?? null, epoch_no: activeNo, used_tokens: used, window_tokens: baseWin,
      used_pct: baseWin > 0 ? Math.min(100, Math.round((used / baseWin) * 100)) : 0,
      turns_in_context_epoch: Math.max(1, snap.entries.filter((e) => e.seq > (active?.boundary_seq ?? 0) && e.kind.kind === 'user_message').length),
      measurement_source: 'demo_estimate',
    }
  })
}

export function emitDemoContextEpochDelta(ctx: DemoContextEpochContext, delta: StreamDeltaEvent): void {
  const sid = delta.kind === 'switchover' ? delta.trace.session_id : delta.session_id
  ctx.emit((t) => t.kind === 'session_timeline' && t.session_id === sid, { channel: 'session_delta', delta })
}

/** Increments active segment `compaction_count` and emits reminder when `>= compaction_limit` & past snooze `+1`. */
export function onDemoSessionCompacted(ctx: DemoContextEpochContext, sessionId: SessionId): void {
  const snap = ctx.sessions.get(sessionId); if (!snap) return
  const activeItems = ensureContextEpochs(ctx, snap).filter((x) => x.status === 'active')
  let maxCount = 0
  for (const item of activeItems) { item.compaction_count = (item.compaction_count ?? 0) + 1; maxCount = Math.max(maxCount, item.compaction_count) }
  const policy = ctx.state.roomOverrides.get(sessionId) ?? ctx.state.globalPolicy
  const limit = policy.compaction_limit; const snoozedUntil = ctx.state.snoozedUntilCompaction.get(sessionId) ?? 0
  if (policy.action !== 'manual_only' && limit != null && maxCount >= limit && maxCount >= snoozedUntil) {
    const win = snap.context_usage?.window_tokens ?? 200_000
    const usedPct = win > 0 ? Math.min(100, Math.round(((snap.context_usage?.used_tokens ?? 0) / win) * 100)) : 0
    const delta: Extract<StreamDeltaEvent, { kind: 'epoch_reminder_suggested' }> & { compaction_count: number } = {
      kind: 'epoch_reminder_suggested', session_id: sessionId, bot_ids: activeItems.map((x) => x.bot_id),
      used_pct: usedPct, reason: `compaction_limit:${maxCount}`, seq: ctx.nextStreamSeq(), compaction_count: maxCount,
    }
    emitDemoContextEpochDelta(ctx, delta)
  }
}

export function handleDemoContextEpochQuery(ctx: DemoContextEpochContext, req: QueryRequest): QueryResponse | null {
  if (req.op === 'list_context_epochs') {
    const snap = ctx.sessions.get(req.session_id); if (!snap) fail('not_found', `Session not found: ${req.session_id}`)
    const all = ensureContextEpochs(ctx, snap)
    const filtered = req.include_archived ? all : all.filter((x) => !x.archived_in_ui)
    return { op: 'context_epoch_list', session_id: req.session_id, room_boundary_seq: ctx.state.roomBoundaryBySession.get(req.session_id) ?? 0, epochs: filtered.map((x) => ({ ...x })), member_usage: buildUsage(ctx, snap, all) }
  }
  if (req.op === 'get_epoch_capsule') {
    const cap = ctx.state.capsulesById.get(req.capsule_id)
    if (!cap || cap.session_id !== req.session_id) fail('not_found', `Capsule not found: ${req.capsule_id}`)
    return { op: 'epoch_capsule_detail', capsule: { ...cap, digest: cap.digest ? { ...cap.digest } : undefined } }
  }
  if (req.op === 'get_epoch_policy') {
    const room = req.session_id ? (ctx.state.roomOverrides.get(req.session_id) ?? null) : null
    return { op: 'epoch_policy_detail', effective: room ? { ...room } : { ...ctx.state.globalPolicy }, room_override: room ? { ...room } : null, global_default: { ...ctx.state.globalPolicy } }
  }
  return null
}

export function handleDemoContextEpochCommand(ctx: DemoContextEpochContext, req: CommandRequest): CommandResponse | null {
  if (req.op === 'rotate_context_epoch') {
    if (!UUID_V7_RE.test(req.command_id)) fail('validation_failed', 'command_id must be a canonical lowercase UUIDv7')
    const snap = ctx.sessions.get(req.session_id); if (!snap) fail('not_found', `Session not found: ${req.session_id}`)
    const list = ensureContextEpochs(ctx, snap); const members = memberBotIds(ctx, snap)
    const targetBots = req.scope.kind === 'whole_room' ? members : req.scope.kind === 'single_bot' ? [req.scope.bot_id] : req.scope.bot_ids
    const inheritMode: EpochInheritMode = req.inherit_mode ?? 'handoff_capsule'
    const rotationId = demoUuidV7(++ctx.state.counter); const dividerSeq = (snap.head_seq || snap.entries.length) + 1; const now = ctx.nowMs()
    const prevIds: UuidV7[] = []; const nextSummaries: BotContextEpochSummaryCompat[] = []; let sharedCapsuleId: UuidV7 | null = null
    for (const botId of targetBots) {
      const cur = list.find((x) => x.bot_id === botId && x.status === 'active'); const nextNo = (cur?.epoch_no ?? 1) + 1
      if (cur) { cur.status = 'sealed'; prevIds.push(cur.context_epoch_id) }
      const contextEpochId = demoUuidV7(++ctx.state.counter)
      const capsuleId = inheritMode === 'handoff_capsule' ? (sharedCapsuleId ?? (sharedCapsuleId = demoUuidV7(++ctx.state.counter))) : null
      const summary: BotContextEpochSummaryCompat = {
        context_epoch_id: contextEpochId, session_id: req.session_id, bot_id: botId, epoch_no: nextNo, rotation_id: rotationId,
        parent_context_epoch_id: cur?.context_epoch_id ?? null, boundary_seq: dividerSeq, inherit_mode: inheritMode, capsule_id: capsuleId,
        inject_memory: inheritMode !== 'clean_slate', status: 'active', title: req.focus_hint?.trim() || `${snap.summary.title} #${nextNo}`, archived_in_ui: false, created_at_ms: now, compaction_count: 0,
      }
      list.push(summary); nextSummaries.push(summary)
      if (capsuleId && !ctx.state.capsulesById.has(capsuleId)) {
        ctx.state.capsulesById.set(capsuleId, {
          capsule_id: capsuleId, session_id: req.session_id, bot_id: botId, context_epoch_id: contextEpochId, source_through_seq: Math.max(0, dividerSeq - 1),
          generation_source: 'speculative_reuse', focus_hint: req.focus_hint ?? null,
          digest: { goal: req.focus_hint?.trim() || `Continue ${snap.summary.title} with fresh context`, approved_plan_ref: 'Plan #1 — Keep canonical timeline append-only', architecture_decisions: ['Preserve continuous conversation history in place'], touched_files: ['src/components/AppShell.tsx', 'src/transport/client.ts'], verified_tests: ['npm run typecheck — passed'], open_issues: ['Verify next milestone deliverables'] },
          capsule_sha256: demoSha256(`${capsuleId}:${now}`), user_edited: false, revision: 1, updated_at_ms: now,
        })
      }
    }
    if (req.scope.kind === 'whole_room') ctx.state.roomBoundaryBySession.set(req.session_id, dividerSeq)
    ctx.state.snoozedUntilCompaction.delete(req.session_id)
    const tokensBefore = snap.context_usage?.used_tokens ?? null; const win = snap.context_usage?.window_tokens ?? 200_000
    const tokensAfter = tokensBefore != null ? Math.max(1_200, Math.round(win * 0.07)) : null
    if (snap.context_usage && tokensAfter != null) snap.context_usage = { ...snap.context_usage, used_tokens: tokensAfter }
    const dividerEntry: TimelineEntry = {
      seq: dividerSeq, session_id: req.session_id, timestamp_ms: now,
      kind: { kind: 'context_epoch_divider', rotation_id: rotationId, scope: req.scope, inherit_mode: inheritMode, epoch_no: Math.max(...nextSummaries.map((s) => s.epoch_no), 2), capsule_id: sharedCapsuleId, tokens_before: tokensBefore, tokens_after: tokensAfter, measurement_source: tokensBefore != null ? 'estimated' : 'unavailable', trigger_source: req.trigger_source ?? 'manual_ui', undo_state: 'available' },
    }
    snap.entries = [...snap.entries, dividerEntry]; snap.head_seq = dividerSeq
    ctx.state.rotationsById.set(rotationId, { rotationId, sessionId: req.session_id, dividerSeq, scope: req.scope, prevEpochIds: prevIds, nextEpochIds: nextSummaries.map((s) => s.context_epoch_id), tokensBefore, reverted: false })
    emitDemoContextEpochDelta(ctx, { kind: 'context_epoch_rotated', session_id: req.session_id, rotation_id: rotationId, divider_seq: dividerSeq, seq: ctx.nextStreamSeq() })
    return { op: 'context_epoch_rotated', rotation_id: rotationId, session_id: req.session_id, divider_seq: dividerSeq, active_epochs: nextSummaries, tokens_before: tokensBefore, tokens_after: tokensAfter }
  }
  if (req.op === 'undo_epoch_rotation') {
    if (!UUID_V7_RE.test(req.command_id)) fail('validation_failed', 'command_id must be a canonical lowercase UUIDv7')
    const rot = ctx.state.rotationsById.get(req.rotation_id); const snap = ctx.sessions.get(req.session_id)
    if (!rot || !snap || rot.sessionId !== req.session_id) fail('not_found', `Rotation not found: ${req.rotation_id}`)
    if (snap.entries.some((e) => e.seq > rot.dividerSeq && (e.kind.kind === 'user_message' || e.kind.kind === 'assistant_message'))) {
      snap.entries = snap.entries.map((e) => e.seq === rot.dividerSeq && e.kind.kind === 'context_epoch_divider' ? { ...e, kind: { ...e.kind, undo_state: 'unavailable_has_new_messages' } } : e)
      fail('conflict', 'UnavailableHasNewMessages: new messages already exist in this segment')
    }
    const list = ensureContextEpochs(ctx, snap)
    for (const item of list) { if (rot.nextEpochIds.includes(item.context_epoch_id)) item.status = 'reverted'; if (rot.prevEpochIds.includes(item.context_epoch_id)) item.status = 'active' }
    rot.reverted = true
    snap.entries = snap.entries.map((e) => e.seq === rot.dividerSeq && e.kind.kind === 'context_epoch_divider' ? { ...e, kind: { ...e.kind, undo_state: 'reverted' } } : e)
    if (snap.context_usage && rot.tokensBefore != null) snap.context_usage = { ...snap.context_usage, used_tokens: rot.tokensBefore }
    emitDemoContextEpochDelta(ctx, { kind: 'context_epoch_reverted', session_id: req.session_id, rotation_id: req.rotation_id, seq: ctx.nextStreamSeq() })
    return { op: 'context_epoch_reverted', session_id: req.session_id, rotation_id: req.rotation_id, restored_epochs: list.filter((x) => rot.prevEpochIds.includes(x.context_epoch_id)), native_resume_status: 'resumed_previous_segment' }
  }
  if (req.op === 'update_epoch_capsule') {
    const cap = ctx.state.capsulesById.get(req.capsule_id)
    if (!cap || cap.session_id !== req.session_id) fail('not_found', `Capsule not found: ${req.capsule_id}`)
    if ((cap.revision ?? 1) !== req.expected_revision) fail('conflict', 'Capsule revision mismatch')
    const updated: EpochCapsuleView = { ...cap, digest: { ...req.digest }, user_edited: true, revision: (cap.revision ?? 1) + 1, updated_at_ms: ctx.nowMs(), capsule_sha256: demoSha256(`${cap.capsule_id}:${JSON.stringify(req.digest)}`) }
    ctx.state.capsulesById.set(req.capsule_id, updated)
    return { op: 'epoch_capsule_updated', capsule: { ...updated } }
  }
  if (req.op === 'set_epoch_policy') {
    const next = serializeEpochPolicyForWire(req.policy as EpochRotationPolicyCompat)
    if (req.session_id == null) ctx.state.globalPolicy = next
    else ctx.state.roomOverrides.set(req.session_id, next)
    return { op: 'epoch_policy_updated', session_id: req.session_id ?? null, policy: { ...next } }
  }
  if (req.op === 'manage_context_epoch') {
    const snap = ctx.sessions.get(req.session_id); if (!snap) fail('not_found', `Session not found: ${req.session_id}`)
    const list = ensureContextEpochs(ctx, snap); const target = list.find((x) => x.context_epoch_id === req.context_epoch_id) ?? null
    if (req.action.kind === 'rename' && target) target.title = req.action.title.trim() || target.title
    if (req.action.kind === 'set_archived_in_ui' && target) target.archived_in_ui = req.action.archived
    if (req.action.kind === 'snooze_reminder') {
      const curCount = target?.compaction_count ?? Math.max(0, ...list.filter((x) => x.status === 'active').map((x) => x.compaction_count ?? 0))
      ctx.state.snoozedUntilCompaction.set(req.session_id, curCount + 1)
    }
    return { op: 'context_epoch_managed', session_id: req.session_id, context_epoch: target ? { ...target } : null }
  }
  return null
}
