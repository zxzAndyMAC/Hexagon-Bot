// Cohesive Wave 3.2B-1 DemoTransport controller (<= 450 lines, D40 anti-bloat).
// Implements exact @hexagon/protocol-ts queries/commands/streams for Group Tasks,
// FTS5 Global History Search, 5 Session Deep Ops, and Workspace Context Policy.
import {
  MAX_ASSISTANT_FULL_TEXT_BYTES,
  MAX_GROUP_TASK_PAGE_LIMIT,
  MAX_MEDIA_CHUNK_BYTES,
  MAX_TIMELINE_TEXT_CHUNK_BYTES,
  MIN_TIMELINE_TEXT_CHUNK_BYTES,
  type Bot,
  type BotId,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type Group,
  type GroupId,
  type GroupTask,
  type GroupTaskComment,
  type GroupTaskId,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type SessionId,
  type SessionSummary,
  type StreamPayload,
  type StreamTopic,
  type TimelineEntry,
  type TurnId,
  type WorkspaceContextPolicySnapshot,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException } from './client'
import { demoSha256Hex } from './demoW3Seed'
import {
  buildDemoSessionMarkdown,
  buildDemoWorkspacePolicy,
  capForkPermissionMode,
  runDemoHistorySearch,
  seedDemoGroupTasks,
  sliceUtf8Chunk,
} from './demoW32bSeed'

export interface DemoW32bHostContext {
  sessions: Map<SessionId, CanonicalSessionSnapshot>
  bots: Bot[]
  groups: Group[]
  nextId: (prefix: string) => string
  nowMs: () => number
  requireSession: (id: SessionId) => CanonicalSessionSnapshot
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
  dispatchSimulatedTurn: (snap: CanonicalSessionSnapshot, userText: string, mentions: BotId[]) => TurnId[]
}

const CLOSED_STATUSES = new Set<GroupTask['status']>(['done', 'cancelled'])

function err(code: 'not_found' | 'conflict' | 'validation_failed' | 'unknown_side_effect_in_flight', message: string): ProtocolErrorException {
  return new ProtocolErrorException({ code, message, retryable: false, recovery_action: { kind: 'none' } })
}

export class DemoW32bController {
  private tasks: Map<GroupTaskId, GroupTask>
  private commentsByTask: Map<GroupTaskId, GroupTaskComment[]>
  private forkByCommandId = new Map<string, Extract<CommandResponse, { op: 'session_forked' }>>()
  private retryByCommandId = new Map<string, Extract<CommandResponse, { op: 'last_turn_retried' }>>()
  private failedTurnSessions = new Set<SessionId>()
  private unknownSideEffectSessions = new Set<SessionId>()
  private policyOverrides = new Map<string, Partial<WorkspaceContextPolicySnapshot>>()
  private readonly host: DemoW32bHostContext

  constructor(host: DemoW32bHostContext, baseTs: number) {
    this.host = host
    const seeded = seedDemoGroupTasks(baseTs)
    this.tasks = seeded.tasks
    this.commentsByTask = seeded.commentsByTask
  }

  markSessionFailed(sessionId: SessionId, unknownSideEffect = false): void {
    this.failedTurnSessions.add(sessionId)
    if (unknownSideEffect) this.unknownSideEffectSessions.add(sessionId)
    else this.unknownSideEffectSessions.delete(sessionId)
  }

  clearSessionFailed(sessionId: SessionId): void {
    this.failedTurnSessions.delete(sessionId)
    this.unknownSideEffectSessions.delete(sessionId)
  }

  onGroupDeleted(groupId: GroupId): void {
    for (const [id, task] of this.tasks.entries()) {
      if (task.group_id === groupId) {
        this.tasks.delete(id)
        this.commentsByTask.delete(id)
      }
    }
  }

  setWorkspacePolicyOverride(sessionOrScopeId: string, override: Partial<WorkspaceContextPolicySnapshot> | null): void {
    if (!override) this.policyOverrides.delete(sessionOrScopeId)
    else this.policyOverrides.set(sessionOrScopeId, override)
  }

  private emitGroupTaskEvent(
    kind: 'created' | 'updated' | 'comment_added' | 'deleted',
    taskId: GroupTaskId,
    groupId: GroupId,
    sessionId: SessionId | null,
    task: GroupTask | null,
    comment: GroupTaskComment | null,
    ts: number,
  ): void {
    this.host.emit(
      (topic) => topic.kind === 'group_tasks' && (topic.group_id == null || topic.group_id === groupId),
      {
        channel: 'group_task_changed',
        event: {
          kind,
          task_id: taskId,
          group_id: groupId,
          session_id: sessionId,
          task: task ? { ...task } : null,
          comment: comment ? { ...comment } : null,
          updated_at_ms: ts,
        },
      },
    )
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'list_group_tasks': {
        const includeClosed = Boolean(req.include_closed)
        const all = [...this.tasks.values()]
          .filter((tk) => {
            if (req.group_id && tk.group_id !== req.group_id) return false
            if (req.session_id && tk.session_id !== req.session_id) return false
            if (!includeClosed && CLOSED_STATUSES.has(tk.status)) return false
            return true
          })
          .sort((a, b) => b.updated_at_ms - a.updated_at_ms)
        const limit = Math.min(Math.max(1, req.limit ?? MAX_GROUP_TASK_PAGE_LIMIT), MAX_GROUP_TASK_PAGE_LIMIT)
        const offset = Math.max(0, req.offset ?? 0)
        const page = all.slice(offset, offset + limit).map((tk) => ({ ...tk }))
        return { op: 'group_task_list', tasks: page, total_count: all.length, has_more: offset + page.length < all.length }
      }

      case 'get_group_task': {
        const task = this.tasks.get(req.task_id)
        if (!task) throw err('not_found', `Group task ${req.task_id} not found`)
        const allComments = this.commentsByTask.get(req.task_id) ?? []
        const limit = Math.min(Math.max(1, req.comment_limit ?? MAX_GROUP_TASK_PAGE_LIMIT), MAX_GROUP_TASK_PAGE_LIMIT)
        const offset = Math.max(0, req.comment_offset ?? 0)
        const slice = allComments.slice(offset, offset + limit).map((c) => ({ ...c }))
        return {
          op: 'group_task_detail',
          task: { ...task },
          comments: slice,
          has_more_comments: offset + slice.length < allComments.length,
        }
      }

      case 'search_history': {
        const res = runDemoHistorySearch(this.host.sessions.values(), req)
        return { op: 'history_search_results', ...res }
      }

      case 'read_timeline_entry_text_chunk': {
        if (!Number.isInteger(req.seq) || req.seq < 1) {
          throw err('validation_failed', 'seq must be >= 1')
        }
        if (
          !Number.isInteger(req.offset) ||
          req.offset < 0 ||
          req.offset > MAX_ASSISTANT_FULL_TEXT_BYTES
        ) {
          throw err('validation_failed', `offset must be in 0..=${MAX_ASSISTANT_FULL_TEXT_BYTES}`)
        }
        if (
          !Number.isInteger(req.max_bytes) ||
          req.max_bytes < MIN_TIMELINE_TEXT_CHUNK_BYTES ||
          req.max_bytes > MAX_TIMELINE_TEXT_CHUNK_BYTES
        ) {
          throw err(
            'validation_failed',
            `max_bytes must be in ${MIN_TIMELINE_TEXT_CHUNK_BYTES}..=${MAX_TIMELINE_TEXT_CHUNK_BYTES}`,
          )
        }
        const snap = this.host.requireSession(req.session_id)
        const entry = snap.entries.find((e) => e.seq === req.seq)
        if (!entry || entry.kind.kind !== 'assistant_message') {
          throw err('not_found', `Assistant timeline entry seq=${req.seq} not found`)
        }
        const fullText = entry.kind.text
        const allBytes = new TextEncoder().encode(fullText)
        const totalBytes = allBytes.length
        if (req.offset > totalBytes) {
          throw err('validation_failed', 'offset exceeds total_bytes')
        }
        if (req.offset < totalBytes && (allBytes[req.offset] & 0xc0) === 0x80) {
          throw err('validation_failed', 'offset is not on a UTF-8 char boundary')
        }
        let end = Math.min(totalBytes, req.offset + req.max_bytes)
        while (end < totalBytes && end > req.offset && (allBytes[end] & 0xc0) === 0x80) {
          end -= 1
        }
        if (req.offset < totalBytes && end === req.offset) {
          throw err('validation_failed', 'max_bytes too small for UTF-8 character')
        }
        const done = end >= totalBytes
        const textChunk = new TextDecoder().decode(allBytes.slice(req.offset, end))
        return {
          op: 'timeline_entry_text_chunk',
          session_id: snap.summary.session_id,
          seq: entry.seq,
          content_sha256: entry.kind.full_text_sha256 ?? demoSha256Hex(fullText),
          total_bytes: totalBytes,
          offset: req.offset,
          text_chunk: textChunk,
          next_offset: done ? null : end,
          done,
        }
      }

      case 'export_session_markdown': {
        const snap = this.host.requireSession(req.session_id)
        const built = buildDemoSessionMarkdown(snap, this.host.bots, Boolean(req.include_tool_summaries))
        const { chunk, totalBytes, nextOffset, done } = sliceUtf8Chunk(
          built.markdown,
          req.offset ?? 0,
          req.max_bytes ?? MAX_MEDIA_CHUNK_BYTES,
        )
        return {
          op: 'session_markdown_chunk',
          session_id: snap.summary.session_id,
          suggested_filename: built.filename,
          content_sha256: built.sha256,
          total_bytes: totalBytes,
          offset: Math.min(Math.max(0, req.offset ?? 0), totalBytes),
          markdown_chunk: chunk,
          next_offset: nextOffset,
          done,
        }
      }

      case 'get_workspace_context_policy': {
        const snap = this.host.requireSession(req.session_id)
        const wsScopeId = snap.summary.workspace.kind !== 'unbound' ? snap.summary.workspace.scope_id : null
        const override =
          this.policyOverrides.get(req.session_id) ?? (wsScopeId ? this.policyOverrides.get(wsScopeId) : undefined)
        return { op: 'workspace_context_policy', policy: buildDemoWorkspacePolicy(snap, override) }
      }

      default:
        return null
    }
  }

  handleCommand(req: CommandRequest, ts: number): CommandResponse | null {
    switch (req.op) {
      case 'create_group_task': {
        const title = req.title.trim()
        if (!title || title.length > 200) throw err('validation_failed', 'Group task title must be 1..200 characters.')
        const task: GroupTask = {
          task_id: this.host.nextId('gtask'),
          group_id: req.group_id,
          session_id: req.session_id ?? null,
          title,
          done_means: (req.done_means ?? '').trim(),
          status: req.status ?? 'planned',
          priority: req.priority ?? 'medium',
          owner_bot_id: req.owner_bot_id ?? null,
          linked_turn_id: req.linked_turn_id ?? null,
          linked_needs_you_id: null,
          linked_rel_paths: req.linked_rel_paths ?? [],
          rev: 1,
          comment_count: 0,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.tasks.set(task.task_id, task)
        this.commentsByTask.set(task.task_id, [])
        this.emitGroupTaskEvent('created', task.task_id, task.group_id, task.session_id ?? null, task, null, ts)
        return { op: 'group_task_saved', task: { ...task } }
      }

      case 'update_group_task': {
        const existing = this.tasks.get(req.task_id)
        if (!existing) throw err('not_found', `Group task ${req.task_id} not found`)
        if (existing.rev !== req.expected_rev) {
          throw err('conflict', `Group task revision mismatch: expected ${req.expected_rev}, current ${existing.rev}`)
        }
        const nextOwner =
          req.owner_bot_id == null
            ? existing.owner_bot_id ?? null
            : req.owner_bot_id.op === 'clear'
              ? null
              : req.owner_bot_id.value
        const nextTurn =
          req.linked_turn_id == null
            ? existing.linked_turn_id ?? null
            : req.linked_turn_id.op === 'clear'
              ? null
              : req.linked_turn_id.value
        const updated: GroupTask = {
          ...existing,
          title: req.title != null ? req.title.trim() || existing.title : existing.title,
          done_means: req.done_means != null ? req.done_means : existing.done_means,
          status: req.status ?? existing.status,
          priority: req.priority ?? existing.priority,
          owner_bot_id: nextOwner,
          linked_turn_id: nextTurn,
          linked_rel_paths: req.linked_rel_paths ?? existing.linked_rel_paths,
          rev: existing.rev + 1,
          updated_at_ms: ts,
        }
        this.tasks.set(updated.task_id, updated)
        this.emitGroupTaskEvent('updated', updated.task_id, updated.group_id, updated.session_id ?? null, updated, null, ts)
        return { op: 'group_task_saved', task: { ...updated } }
      }

      case 'add_group_task_comment': {
        const existing = this.tasks.get(req.task_id)
        if (!existing) throw err('not_found', `Group task ${req.task_id} not found`)
        const body = req.body.trim()
        if (!body) throw err('validation_failed', 'Comment body must not be empty.')
        const comment: GroupTaskComment = {
          comment_id: this.host.nextId('gcmt'),
          task_id: existing.task_id,
          author_kind: 'user',
          author_bot_id: null,
          author_display: 'User',
          body,
          reply_to_comment_id: req.reply_to_comment_id ?? null,
          created_at_ms: ts,
        }
        const list = this.commentsByTask.get(existing.task_id) ?? []
        list.push(comment)
        this.commentsByTask.set(existing.task_id, list)
        const updated: GroupTask = { ...existing, comment_count: list.length, rev: existing.rev + 1, updated_at_ms: ts }
        this.tasks.set(updated.task_id, updated)
        this.emitGroupTaskEvent('comment_added', updated.task_id, updated.group_id, updated.session_id ?? null, updated, comment, ts)
        return { op: 'group_task_comment_added', comment: { ...comment }, task_rev: updated.rev }
      }

      case 'delete_group_task': {
        const existing = this.tasks.get(req.task_id)
        if (!existing) throw err('not_found', `Group task ${req.task_id} not found`)
        if (existing.rev !== req.expected_rev) {
          throw err('conflict', `Group task revision mismatch: expected ${req.expected_rev}, current ${existing.rev}`)
        }
        this.tasks.delete(req.task_id)
        this.commentsByTask.delete(req.task_id)
        this.emitGroupTaskEvent('deleted', existing.task_id, existing.group_id, existing.session_id ?? null, null, null, ts)
        return { op: 'group_task_deleted', task_id: req.task_id }
      }

      case 'fork_session': {
        const cached = this.forkByCommandId.get(req.command_id)
        if (cached) return cached
        const source = this.host.requireSession(req.source_session_id)
        if (source.summary.is_running) throw err('conflict', 'Cannot fork while source session is running.')
        if (req.up_to_seq > source.head_seq) throw err('validation_failed', 'up_to_seq exceeds source session head_seq.')
        const newSessionId = this.host.nextId('sess-fork')
        const copiedEntries: TimelineEntry[] = source.entries
          .filter((e) => e.seq <= req.up_to_seq)
          .map((e) => ({ ...e, session_id: newSessionId }))
        const lastSeq = copiedEntries.length > 0 ? copiedEntries[copiedEntries.length - 1].seq : 0
        const summary: SessionSummary = {
          ...source.summary,
          session_id: newSessionId,
          title: req.title?.trim() || `${source.summary.title} (Fork)`,
          parent_session_id: source.summary.session_id,
          forked_from_seq: req.up_to_seq,
          permission_mode: capForkPermissionMode(source.summary.permission_mode),
          last_seq: lastSeq,
          is_running: false,
          archived: false,
          pinned: false,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.host.sessions.set(newSessionId, {
          summary,
          from_seq: copiedEntries.length > 0 ? copiedEntries[0].seq : 0,
          head_seq: lastSeq,
          truncated: false,
          entries: copiedEntries,
          active_turns: [],
          active_cua: null,
          context_usage: source.context_usage ? { ...source.context_usage } : null,
        })
        const res: Extract<CommandResponse, { op: 'session_forked' }> = {
          op: 'session_forked',
          session: { ...summary },
          source_session_id: source.summary.session_id,
          forked_at_seq: req.up_to_seq,
        }
        this.forkByCommandId.set(req.command_id, res)
        return res
      }

      case 'edit_and_regenerate': {
        const source = this.host.requireSession(req.session_id)
        if (source.summary.is_running) throw err('conflict', 'Cannot edit and regenerate while session is running.')
        const targetEntry = source.entries.find((e) => e.seq === req.target_user_seq)
        if (!targetEntry || targetEntry.kind.kind !== 'user_message') {
          throw err('validation_failed', `Timeline entry #${req.target_user_seq} is not a user_message.`)
        }
        const newText = req.new_text.trim()
        if (!newText) throw err('validation_failed', 'Edited prompt text must not be empty.')
        const branchedBeforeSeq = Math.max(0, req.target_user_seq - 1)
        const branchId = this.host.nextId('sess-branch')
        const prefixEntries: TimelineEntry[] = source.entries
          .filter((e) => e.seq <= branchedBeforeSeq)
          .map((e) => ({ ...e, session_id: branchId }))
        const userEntrySeq = branchedBeforeSeq + 1
        const newUserEntry: TimelineEntry = {
          seq: userEntrySeq,
          session_id: branchId,
          timestamp_ms: ts,
          kind: { kind: 'user_message', text: newText, attachments: [], mentions: req.mentions ?? [] },
        }
        const branchSummary: SessionSummary = {
          ...source.summary,
          session_id: branchId,
          title: `${source.summary.title} (Edited)`,
          parent_session_id: source.summary.session_id,
          forked_from_seq: branchedBeforeSeq,
          permission_mode: capForkPermissionMode(source.summary.permission_mode),
          last_seq: userEntrySeq,
          is_running: true,
          archived: false,
          pinned: false,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        const branchSnap: CanonicalSessionSnapshot = {
          summary: branchSummary,
          from_seq: 1,
          head_seq: userEntrySeq,
          truncated: false,
          entries: [...prefixEntries, newUserEntry],
          active_turns: [],
          active_cua: null,
          context_usage: source.context_usage ? { ...source.context_usage } : null,
        }
        this.host.sessions.set(branchId, branchSnap)
        const dispatchedTurnIds = this.host.dispatchSimulatedTurn(branchSnap, newText, req.mentions ?? [])
        return {
          op: 'session_edited_and_regenerated',
          branch_session: { ...branchSummary },
          source_session_id: source.summary.session_id,
          branched_before_seq: branchedBeforeSeq,
          user_entry_seq: userEntrySeq,
          dispatched_turn_ids: dispatchedTurnIds,
        }
      }

      case 'retry_last_turn': {
        const cached = this.retryByCommandId.get(req.command_id)
        if (cached) return cached
        const snap = this.host.requireSession(req.session_id)
        if (snap.summary.is_running) throw err('conflict', 'Cannot retry while session is already running.')
        if (this.unknownSideEffectSessions.has(req.session_id)) {
          throw err('unknown_side_effect_in_flight', 'Cannot retry while a paused unknown side-effect turn exists.')
        }
        let lastUserIdx = -1
        for (let i = snap.entries.length - 1; i >= 0; i -= 1) {
          if (snap.entries[i].kind.kind === 'user_message') {
            lastUserIdx = i
            break
          }
        }
        if (lastUserIdx < 0) throw err('conflict', 'No prior user message available to retry.')
        const lastUser = snap.entries[lastUserIdx]
        const hasAssistantAfter = snap.entries.slice(lastUserIdx + 1).some((e) => e.kind.kind === 'assistant_message')
        if (hasAssistantAfter && !this.failedTurnSessions.has(req.session_id)) {
          throw err('conflict', 'The latest turn already completed successfully.')
        }
        this.clearSessionFailed(req.session_id)
        snap.summary.is_running = true
        snap.summary.updated_at_ms = ts
        const userKind = lastUser.kind as Extract<TimelineEntry['kind'], { kind: 'user_message' }>
        const retryText = userKind.text.replace(/trigger_error/gi, 'retried prompt')
        const dispatchedTurnIds = this.host.dispatchSimulatedTurn(snap, retryText, userKind.mentions)
        const res: Extract<CommandResponse, { op: 'last_turn_retried' }> = {
          op: 'last_turn_retried',
          session_id: req.session_id,
          user_entry_seq: lastUser.seq,
          dispatched_turn_ids: dispatchedTurnIds,
        }
        this.retryByCommandId.set(req.command_id, res)
        return res
      }

      case 'delete_session': {
        const snap = this.host.requireSession(req.session_id)
        if (snap.summary.is_running) throw err('conflict', 'Cannot permanently delete a running session.')
        this.host.sessions.delete(req.session_id)
        this.clearSessionFailed(req.session_id)
        for (const [id, task] of this.tasks.entries()) {
          if (task.session_id === req.session_id) {
            this.tasks.set(id, { ...task, session_id: null, linked_turn_id: null })
          }
        }
        return { op: 'session_deleted', session_id: req.session_id }
      }

      default:
        return null
    }
  }
}
