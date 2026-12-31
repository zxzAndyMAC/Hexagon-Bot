// Wave 3.2B-1 Persistent Group Tasks Store Slice (D40 anti-bloat).
// Single authoritative source via daemon RPCs + StreamTopic::GroupTasks (zero client dual-track).
import {
  MAX_GROUP_TASK_FORCE_REASON_BYTES,
  MAX_GROUP_TASK_PAGE_LIMIT,
  type BotId,
  type CloseActor,
  type GroupId,
  type GroupTask,
  type GroupTaskChangedEvent,
  type GroupTaskCloseBlockReason,
  type GroupTaskComment,
  type GroupTaskCommentId,
  type GroupTaskId,
  type GroupTaskPriority,
  type GroupTaskStatus,
  type OptionalStringPatch,
  type ProtocolError,
  type SafeU64,
  type SessionId,
  type TurnId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeProtocolError,
  requireNativeCommand,
  shouldRouteUpdateGroupTaskNative,
  type StreamSubscriptionHandle,
} from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export type GroupTasksSliceHost = W3Slice &
  W3SliceHost & {
    beginNativePrompt: () => void
    endNativePrompt: () => void
  }

export const EMPTY_GROUP_TASK_IDS: readonly GroupTaskId[] = Object.freeze([])
export const EMPTY_GROUP_TASK_COMMENTS: readonly GroupTaskComment[] = Object.freeze([])

export interface GroupTaskCloseGuardState {
  task: GroupTask
  targetStatus: 'done' | 'cancelled'
  reasons: GroupTaskCloseBlockReason[]
  errorMessage: string | null
}

function isCloseBlockReason(raw: unknown): raw is GroupTaskCloseBlockReason {
  if (!raw || typeof raw !== 'object') return false
  const rec = raw as Record<string, unknown>
  switch (rec.kind) {
    case 'active_child_turns':
    case 'unresolved_needs_you':
    case 'unresolved_ask_wizards':
    case 'unresolved_failed_branches':
    case 'blocking_open_prs':
      return typeof rec.count === 'number' && Number.isFinite(rec.count)
    case 'last_linked_turn_not_completed':
      return true
    case 'dependency_query_failed':
      return typeof rec.source === 'string' && rec.source.trim().length > 0
    default:
      return false
  }
}

function tryParseCloseBlockReasonsJson(raw: string): GroupTaskCloseBlockReason[] | null {
  try {
    const parsed: unknown = JSON.parse(raw)
    const list = Array.isArray(parsed)
      ? parsed
      : parsed && typeof parsed === 'object'
        ? ((parsed as Record<string, unknown>).close_guard_reasons ??
          (parsed as Record<string, unknown>).block_reasons ??
          (parsed as Record<string, unknown>).reasons ??
          (isCloseBlockReason(parsed) ? [parsed] : null))
        : null
    if (Array.isArray(list)) {
      const valid = list.filter(isCloseBlockReason)
      if (valid.length > 0) return valid
    }
  } catch {
    return null
  }
  return null
}

/** Parses structured `GroupTaskCloseBlockReason[]` from a daemon close-guard `ProtocolError`. */
export function parseGroupTaskCloseBlockReasons(
  error: ProtocolError,
): GroupTaskCloseBlockReason[] | null {
  const candidates = [error.details, error.message].filter(
    (s): s is string => typeof s === 'string' && s.trim().length > 0,
  )
  for (const raw of candidates) {
    const trimmed = raw.trim()
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      const direct = tryParseCloseBlockReasonsJson(trimmed)
      if (direct) return direct
    }
    const firstBrace = trimmed.indexOf('{')
    const lastBrace = trimmed.lastIndexOf('}')
    if (firstBrace >= 0 && lastBrace > firstBrace) {
      const extracted = tryParseCloseBlockReasonsJson(trimmed.slice(firstBrace, lastBrace + 1))
      if (extracted) return extracted
    }
    const firstBracket = trimmed.indexOf('[')
    const lastBracket = trimmed.lastIndexOf(']')
    if (firstBracket >= 0 && lastBracket > firstBracket) {
      const extracted = tryParseCloseBlockReasonsJson(trimmed.slice(firstBracket, lastBracket + 1))
      if (extracted) return extracted
    }
  }
  return null
}

export interface GroupTaskListMeta {
  totalCount: number
  hasMore: boolean
  loading: boolean
  includeClosed: boolean
}

export interface GroupTaskCommentsState {
  comments: GroupTaskComment[]
  hasMore: boolean
  loading: boolean
}

export interface GroupTasksSlice {
  groupTasksById: Record<GroupTaskId, GroupTask>
  groupTaskIdsByGroup: Record<GroupId, GroupTaskId[]>
  groupTaskMetaByGroup: Record<GroupId, GroupTaskListMeta>
  groupTaskCommentsByTask: Record<GroupTaskId, GroupTaskCommentsState>
  activeGroupTasksSubGroupId: GroupId | null
  groupTaskCloseGuard: GroupTaskCloseGuardState | null
  groupTaskForceCloseBusy: boolean
  groupTaskCloseGuardError: string | null

  listGroupTasks: (
    groupId: GroupId,
    opts?: { sessionId?: SessionId | null; includeClosed?: boolean; limit?: number; offset?: number; append?: boolean },
  ) => Promise<GroupTask[]>
  getGroupTask: (
    taskId: GroupTaskId,
    opts?: { commentLimit?: number; commentOffset?: number; append?: boolean },
  ) => Promise<{ task: GroupTask; comments: GroupTaskComment[]; hasMoreComments: boolean } | null>
  createGroupTask: (args: {
    groupId: GroupId
    sessionId?: SessionId | null
    title: string
    doneMeans?: string
    status?: GroupTaskStatus
    priority?: GroupTaskPriority
    ownerBotId?: BotId | null
    linkedTurnId?: TurnId | null
    linkedRelPaths?: string[]
  }) => Promise<GroupTask | null>
  updateGroupTask: (args: {
    taskId: GroupTaskId
    expectedRev: SafeU64
    title?: string | null
    doneMeans?: string | null
    status?: GroupTaskStatus | null
    priority?: GroupTaskPriority | null
    ownerBotId?: OptionalStringPatch | null
    linkedTurnId?: OptionalStringPatch | null
    linkedRelPaths?: string[] | null
    forceReason?: string | null
  }) => Promise<GroupTask | null>
  forceCloseGroupTask: (args: {
    taskId: GroupTaskId
    expectedRev: SafeU64
    targetStatus: 'done' | 'cancelled'
    forceReason: string
    actor?: CloseActor
  }) => Promise<GroupTask | null>
  dismissGroupTaskCloseGuard: () => void
  addGroupTaskComment: (
    taskId: GroupTaskId,
    body: string,
    replyToCommentId?: GroupTaskCommentId | null,
  ) => Promise<GroupTaskComment | null>
  deleteGroupTask: (taskId: GroupTaskId, expectedRev: SafeU64) => Promise<boolean>
  subscribeGroupTasks: (groupId: GroupId) => Promise<void>
  unsubscribeGroupTasks: () => Promise<void>
  applyGroupTaskChangedEvent: (event: GroupTaskChangedEvent) => void
  resetGroupTasksTransient: () => void
}

const CLOSED_STATUSES = new Set<GroupTaskStatus>(['done', 'cancelled'])

function mergeTaskIntoGroupList(
  ids: GroupTaskId[] | undefined,
  tasksById: Record<GroupTaskId, GroupTask>,
  task: GroupTask,
  includeClosed: boolean,
): GroupTaskId[] {
  const base = (ids ?? []).filter((id) => id !== task.task_id)
  if (!includeClosed && CLOSED_STATUSES.has(task.status)) return base
  const merged = [task.task_id, ...base]
  merged.sort((a, b) => (tasksById[b]?.updated_at_ms ?? 0) - (tasksById[a]?.updated_at_ms ?? 0))
  return merged
}

export function createGroupTasksSlice<T extends GroupTasksSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): GroupTasksSlice {
  let activeSub: StreamSubscriptionHandle | null = null
  let subToken = 0
  let listReqSeq = 0
  let getTaskEpoch = 0
  const getTaskReqSeqByTask = new Map<GroupTaskId, number>()

  const pushErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  const setListLoading = (groupId: GroupId, includeClosed: boolean, loading: boolean) => {
    set((s) => ({
      groupTaskMetaByGroup: {
        ...s.groupTaskMetaByGroup,
        [groupId]: {
          totalCount: s.groupTaskMetaByGroup[groupId]?.totalCount ?? 0,
          hasMore: s.groupTaskMetaByGroup[groupId]?.hasMore ?? false,
          includeClosed,
          loading,
        },
      },
    }) as Partial<T>)
  }

  const setCommentsLoading = (taskId: GroupTaskId, loading: boolean) => {
    set((s) => ({
      groupTaskCommentsByTask: {
        ...s.groupTaskCommentsByTask,
        [taskId]: {
          comments: s.groupTaskCommentsByTask[taskId]?.comments ?? [],
          hasMore: s.groupTaskCommentsByTask[taskId]?.hasMore ?? false,
          loading,
        },
      },
    }) as Partial<T>)
  }

  const refreshAfterConflict = async (taskId: GroupTaskId, groupId?: GroupId) => {
    const client = get().client
    const targetGroupId = groupId ?? get().groupTasksById[taskId]?.group_id
    const includeClosed = targetGroupId ? (get().groupTaskMetaByGroup[targetGroupId]?.includeClosed ?? false) : false
    await Promise.all([
      targetGroupId ? get().listGroupTasks(targetGroupId, { includeClosed }) : Promise.resolve([]),
      get().getGroupTask(taskId).catch(() => null),
    ])
    if (get().client !== client) return
    get().pushToast({ tone: 'info', text: i18n.t('group.taskConflictRefreshed'), code: 'conflict' })
  }

  return {
    groupTasksById: {},
    groupTaskIdsByGroup: {},
    groupTaskMetaByGroup: {},
    groupTaskCommentsByTask: {},
    activeGroupTasksSubGroupId: null,
    groupTaskCloseGuard: null,
    groupTaskForceCloseBusy: false,
    groupTaskCloseGuardError: null,

    listGroupTasks: async (groupId, opts) => {
      const client = get().client
      const seq = ++listReqSeq
      const includeClosed = opts?.includeClosed ?? get().groupTaskMetaByGroup[groupId]?.includeClosed ?? false
      const limit = Math.min(Math.max(1, opts?.limit ?? MAX_GROUP_TASK_PAGE_LIMIT), MAX_GROUP_TASK_PAGE_LIMIT)
      const offset = Math.max(0, opts?.offset ?? 0)
      setListLoading(groupId, includeClosed, true)

      try {
        const res = await client.query({
          op: 'list_group_tasks',
          group_id: groupId,
          session_id: opts?.sessionId ?? null,
          include_closed: includeClosed,
          limit,
          offset,
        })
        if (get().client !== client || seq < listReqSeq) return []
        if (res.op === 'group_task_list') {
          set((s) => {
            const nextById = { ...s.groupTasksById }
            const incomingIds: GroupTaskId[] = []
            for (const tk of res.tasks) {
              nextById[tk.task_id] = tk
              incomingIds.push(tk.task_id)
            }
            const prevIds = opts?.append ? (s.groupTaskIdsByGroup[groupId] ?? []) : []
            const combined = opts?.append
              ? [...prevIds, ...incomingIds.filter((id) => !prevIds.includes(id))]
              : incomingIds
            return {
              groupTasksById: nextById,
              groupTaskIdsByGroup: { ...s.groupTaskIdsByGroup, [groupId]: combined },
              groupTaskMetaByGroup: {
                ...s.groupTaskMetaByGroup,
                [groupId]: { totalCount: res.total_count, hasMore: res.has_more, includeClosed, loading: false },
              },
            } as Partial<T>
          })
          return res.tasks
        }
        return []
      } catch (err) {
        if (get().client === client && seq === listReqSeq) {
          setListLoading(groupId, includeClosed, false)
          pushErr(err)
        }
        return []
      }
    },

    getGroupTask: async (taskId, opts) => {
      const client = get().client
      const epoch = getTaskEpoch
      const reqSeq = (getTaskReqSeqByTask.get(taskId) ?? 0) + 1
      getTaskReqSeqByTask.set(taskId, reqSeq)
      const isLatest = () => epoch === getTaskEpoch && getTaskReqSeqByTask.get(taskId) === reqSeq && get().client === client
      const limit = Math.min(Math.max(1, opts?.commentLimit ?? MAX_GROUP_TASK_PAGE_LIMIT), MAX_GROUP_TASK_PAGE_LIMIT)
      const offset = Math.max(0, opts?.commentOffset ?? 0)
      setCommentsLoading(taskId, true)

      try {
        const res = await client.query({
          op: 'get_group_task',
          task_id: taskId,
          comment_limit: limit,
          comment_offset: offset,
        })
        if (!isLatest()) return null
        if (res.op === 'group_task_detail') {
          set((s) => {
            const prevComments = opts?.append ? (s.groupTaskCommentsByTask[taskId]?.comments ?? []) : []
            const seen = new Set(prevComments.map((c) => c.comment_id))
            const nextComments = opts?.append
              ? [...prevComments, ...res.comments.filter((c) => !seen.has(c.comment_id))]
              : res.comments
            return {
              groupTasksById: { ...s.groupTasksById, [res.task.task_id]: res.task },
              groupTaskCommentsByTask: {
                ...s.groupTaskCommentsByTask,
                [taskId]: { comments: nextComments, hasMore: res.has_more_comments, loading: false },
              },
            } as Partial<T>
          })
          return { task: res.task, comments: res.comments, hasMoreComments: res.has_more_comments }
        }
        return null
      } catch (err) {
        if (isLatest()) {
          setCommentsLoading(taskId, false)
          pushErr(err)
        }
        return null
      }
    },

    createGroupTask: async (args) => {
      const title = args.title.trim()
      if (!title) return null
      const client = get().client
      try {
        const res = await client.command({
          op: 'create_group_task',
          group_id: args.groupId,
          session_id: args.sessionId ?? null,
          title,
          done_means: args.doneMeans ?? '',
          status: args.status ?? 'planned',
          priority: args.priority ?? 'medium',
          owner_bot_id: args.ownerBotId ?? null,
          linked_turn_id: args.linkedTurnId ?? null,
          linked_rel_paths: args.linkedRelPaths ?? [],
        })
        if (get().client !== client) return null
        if (res.op === 'group_task_saved') {
          const task = res.task
          get().applyGroupTaskChangedEvent({
            kind: 'created',
            task_id: task.task_id,
            group_id: task.group_id,
            session_id: task.session_id ?? null,
            task,
            comment: null,
            updated_at_ms: task.updated_at_ms,
          })
          return task
        }
        return null
      } catch (err) {
        if (get().client === client) pushErr(err)
        return null
      }
    },

    updateGroupTask: async (args) => {
      const client = get().client
      let acquiredPrompt = false
      try {
        const trimmedForceReason =
          args.forceReason != null && args.forceReason.trim().length > 0
            ? args.forceReason.trim()
            : null
        const payload = {
          op: 'update_group_task' as const,
          task_id: args.taskId,
          expected_rev: args.expectedRev,
          title: args.title ?? null,
          done_means: args.doneMeans ?? null,
          status: args.status ?? null,
          priority: args.priority ?? null,
          owner_bot_id: args.ownerBotId ?? null,
          linked_turn_id: args.linkedTurnId ?? null,
          linked_rel_paths: args.linkedRelPaths ?? null,
          force_reason: trimmedForceReason,
        }
        const res = shouldRouteUpdateGroupTaskNative(payload)
          ? await (() => {
              const nativeCmd = requireNativeCommand(client, 'update_group_task')
              get().beginNativePrompt()
              acquiredPrompt = true
              return nativeCmd(payload)
            })()
          : await client.command(payload)
        if (get().client !== client) return null
        if (res.op === 'group_task_saved') {
          const task = res.task
          get().applyGroupTaskChangedEvent({
            kind: 'updated',
            task_id: task.task_id,
            group_id: task.group_id,
            session_id: task.session_id ?? null,
            task,
            comment: null,
            updated_at_ms: task.updated_at_ms,
          })
          return task
        }
        return null
      } catch (err) {
        if (get().client !== client) return null
        const pe = normalizeProtocolError(err)
        const blockReasons = parseGroupTaskCloseBlockReasons(pe)
        if (
          blockReasons &&
          (args.status === 'done' || args.status === 'cancelled')
        ) {
          const existing = get().groupTasksById[args.taskId]
          if (existing) {
            set({
              groupTaskCloseGuard: {
                task: existing,
                targetStatus: args.status,
                reasons: blockReasons,
                errorMessage: null,
              },
              groupTaskCloseGuardError: null,
            } as Partial<T>)
            return null
          }
        }
        if (pe.code === 'conflict') {
          await refreshAfterConflict(args.taskId)
          return null
        }
        pushErr(err)
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
      }
    },

    forceCloseGroupTask: async ({ taskId, expectedRev, targetStatus, forceReason, actor = 'human' }) => {
      // Security invariant (P1-5): CloseActor::Bot is NEVER permitted to force-close.
      if (actor !== 'human') {
        const msg = i18n.t('groupTaskCloseGuard.humanOnlyError')
        set({ groupTaskCloseGuardError: msg } as Partial<T>)
        return null
      }
      const trimmed = forceReason.trim()
      if (!trimmed) {
        const msg = i18n.t('groupTaskCloseGuard.reasonRequired')
        set({ groupTaskCloseGuardError: msg } as Partial<T>)
        return null
      }
      const utf8Bytes = new TextEncoder().encode(trimmed).length
      if (utf8Bytes > MAX_GROUP_TASK_FORCE_REASON_BYTES) {
        const msg = i18n.t('groupTaskCloseGuard.reasonTooLong', {
          bytes: utf8Bytes,
          max: MAX_GROUP_TASK_FORCE_REASON_BYTES,
        })
        set({ groupTaskCloseGuardError: msg } as Partial<T>)
        return null
      }
      if (get().groupTaskForceCloseBusy) return null
      const client = get().client
      let acquiredPrompt = false
      set({ groupTaskForceCloseBusy: true, groupTaskCloseGuardError: null } as Partial<T>)
      try {
        const nativeCmd = requireNativeCommand(client, 'update_group_task')
        get().beginNativePrompt()
        acquiredPrompt = true
        const res = await nativeCmd({
          op: 'update_group_task',
          task_id: taskId,
          expected_rev: expectedRev,
          status: targetStatus,
          force_reason: trimmed,
        })
        if (get().client !== client) return null
        if (res.op === 'group_task_saved') {
          const task = res.task
          get().applyGroupTaskChangedEvent({
            kind: 'updated',
            task_id: task.task_id,
            group_id: task.group_id,
            session_id: task.session_id ?? null,
            task,
            comment: null,
            updated_at_ms: task.updated_at_ms,
          })
          set({
            groupTaskCloseGuard: null,
            groupTaskForceCloseBusy: false,
            groupTaskCloseGuardError: null,
          } as Partial<T>)
          void get().getGroupTask(task.task_id)
          return task
        }
        set({ groupTaskForceCloseBusy: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          if (pe.code === 'conflict') {
            const refreshed = await get().getGroupTask(taskId).catch(() => null)
            if (get().client !== client) return null
            set((s) => ({
              groupTaskForceCloseBusy: false,
              groupTaskCloseGuardError: formatProtocolErrorMessage(pe),
              groupTaskCloseGuard:
                s.groupTaskCloseGuard &&
                s.groupTaskCloseGuard.task.task_id === taskId &&
                refreshed?.task
                  ? { ...s.groupTaskCloseGuard, task: refreshed.task }
                  : s.groupTaskCloseGuard,
            }) as Partial<T>)
          } else {
            set({
              groupTaskForceCloseBusy: false,
              groupTaskCloseGuardError: pe.code === 'user_cancelled' ? null : formatProtocolErrorMessage(pe),
            } as Partial<T>)
          }
        }
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
      }
    },

    dismissGroupTaskCloseGuard: () => {
      set({
        groupTaskCloseGuard: null,
        groupTaskForceCloseBusy: false,
        groupTaskCloseGuardError: null,
      } as Partial<T>)
    },

    addGroupTaskComment: async (taskId, body, replyToCommentId) => {
      const trimmed = body.trim()
      if (!trimmed) return null
      const client = get().client
      try {
        const res = await client.command({
          op: 'add_group_task_comment',
          task_id: taskId,
          body: trimmed,
          reply_to_comment_id: replyToCommentId ?? null,
        })
        if (get().client !== client) return null
        if (res.op === 'group_task_comment_added') {
          const existing = get().groupTasksById[taskId]
          const existingComments = get().groupTaskCommentsByTask[taskId]?.comments ?? []
          const alreadyApplied =
            existingComments.some((c) => c.comment_id === res.comment.comment_id) ||
            (existing != null && existing.rev >= res.task_rev)
          const nextTask: GroupTask | null = existing
            ? alreadyApplied
              ? existing
              : {
                  ...existing,
                  rev: Math.max(existing.rev, res.task_rev),
                  comment_count: (existing.comment_count ?? 0) + 1,
                  updated_at_ms: res.comment.created_at_ms,
                }
            : null
          get().applyGroupTaskChangedEvent({
            kind: 'comment_added',
            task_id: taskId,
            group_id: existing?.group_id ?? '',
            session_id: existing?.session_id ?? null,
            task: nextTask,
            comment: res.comment,
            updated_at_ms: res.comment.created_at_ms,
          })
          return res.comment
        }
        return null
      } catch (err) {
        if (get().client === client) pushErr(err)
        return null
      }
    },

    deleteGroupTask: async (taskId, expectedRev) => {
      const client = get().client
      const groupId = get().groupTasksById[taskId]?.group_id
      try {
        const res = await client.command({
          op: 'delete_group_task',
          task_id: taskId,
          expected_rev: expectedRev,
        })
        if (get().client !== client) return false
        if (res.op === 'group_task_deleted') {
          get().applyGroupTaskChangedEvent({
            kind: 'deleted',
            task_id: taskId,
            group_id: groupId ?? '',
            session_id: null,
            task: null,
            comment: null,
            updated_at_ms: Date.now(),
          })
          return true
        }
        return false
      } catch (err) {
        if (get().client !== client) return false
        const pe = normalizeProtocolError(err)
        if (pe.code === 'conflict') {
          await refreshAfterConflict(taskId, groupId)
          return false
        }
        pushErr(err)
        return false
      }
    },

    subscribeGroupTasks: async (groupId) => {
      const token = ++subToken
      if (activeSub) {
        const prev = activeSub
        activeSub = null
        await prev.unsubscribe().catch(() => {})
      }
      const client = get().client
      try {
        const handle = await client.subscribe(
          { kind: 'group_tasks', group_id: groupId },
          {
            onEvent: (payload) => {
              if (payload.channel === 'group_task_changed') get().applyGroupTaskChangedEvent(payload.event)
            },
          },
          { sinceSeq: null },
        )
        if (token !== subToken || get().client !== client) {
          await handle.unsubscribe().catch(() => {})
          return
        }
        activeSub = handle
        set({ activeGroupTasksSubGroupId: groupId } as Partial<T>)
      } catch {
        // Non-fatal: listGroupTasks still serves explicit refreshes.
      }
    },

    unsubscribeGroupTasks: async () => {
      subToken += 1
      if (activeSub) {
        const prev = activeSub
        activeSub = null
        await prev.unsubscribe().catch(() => {})
      }
      set({ activeGroupTasksSubGroupId: null } as Partial<T>)
    },

    applyGroupTaskChangedEvent: (event) => {
      set((s) => {
        if (event.kind === 'deleted') {
          const nextById = { ...s.groupTasksById }
          const targetGroup = event.group_id || nextById[event.task_id]?.group_id || ''
          delete nextById[event.task_id]
          const nextComments = { ...s.groupTaskCommentsByTask }
          delete nextComments[event.task_id]
          const nextIdsByGroup = { ...s.groupTaskIdsByGroup }
          const nextMetaByGroup = { ...s.groupTaskMetaByGroup }
          if (targetGroup && nextIdsByGroup[targetGroup]) {
            const hadId = nextIdsByGroup[targetGroup].includes(event.task_id)
            nextIdsByGroup[targetGroup] = nextIdsByGroup[targetGroup].filter((id) => id !== event.task_id)
            if (hadId && nextMetaByGroup[targetGroup]) {
              nextMetaByGroup[targetGroup] = {
                ...nextMetaByGroup[targetGroup],
                totalCount: Math.max(0, nextMetaByGroup[targetGroup].totalCount - 1),
              }
            }
          }
          return {
            groupTasksById: nextById,
            groupTaskIdsByGroup: nextIdsByGroup,
            groupTaskMetaByGroup: nextMetaByGroup,
            groupTaskCommentsByTask: nextComments,
          } as Partial<T>
        }

        const nextComments = { ...s.groupTaskCommentsByTask }
        let duplicateComment = false
        if (event.comment) {
          const cur = nextComments[event.task_id] ?? { comments: [], hasMore: false, loading: false }
          duplicateComment = cur.comments.some((c) => c.comment_id === event.comment!.comment_id)
          if (!duplicateComment) {
            nextComments[event.task_id] = { ...cur, comments: [...cur.comments, event.comment] }
          }
        }

        const nextById = { ...s.groupTasksById }
        const existing = nextById[event.task_id]
        const incomingTask = event.task ?? null
        let effectiveTask = existing
        if (incomingTask && (!existing || incomingTask.rev >= existing.rev)) {
          const mergedTask =
            duplicateComment && existing && incomingTask.rev === existing.rev
              ? { ...incomingTask, comment_count: Math.max(existing.comment_count ?? 0, incomingTask.comment_count ?? 0) }
              : incomingTask
          nextById[event.task_id] = mergedTask
          effectiveTask = mergedTask
        }

        const targetGroup = event.group_id || effectiveTask?.group_id || ''
        if (!targetGroup || !effectiveTask) {
          return { groupTasksById: nextById, groupTaskCommentsByTask: nextComments } as Partial<T>
        }
        const meta = s.groupTaskMetaByGroup[targetGroup] ?? {
          totalCount: 0,
          hasMore: false,
          loading: false,
          includeClosed: false,
        }
        const prevIds = s.groupTaskIdsByGroup[targetGroup] ?? []
        const wasPresent = prevIds.includes(event.task_id)
        const nextIds = mergeTaskIntoGroupList(prevIds, nextById, effectiveTask, meta.includeClosed)
        const delta = (nextIds.includes(event.task_id) ? 1 : 0) - (wasPresent ? 1 : 0)
        return {
          groupTasksById: nextById,
          groupTaskIdsByGroup: { ...s.groupTaskIdsByGroup, [targetGroup]: nextIds },
          groupTaskMetaByGroup: {
            ...s.groupTaskMetaByGroup,
            [targetGroup]: { ...meta, totalCount: Math.max(0, meta.totalCount + delta) },
          },
          groupTaskCommentsByTask: nextComments,
        } as Partial<T>
      })
    },

    resetGroupTasksTransient: () => {
      subToken += 1
      listReqSeq += 1
      getTaskEpoch += 1
      getTaskReqSeqByTask.clear()
      if (activeSub) {
        const prev = activeSub
        activeSub = null
        void prev.unsubscribe().catch(() => {})
      }
      set({
        groupTasksById: {},
        groupTaskIdsByGroup: {},
        groupTaskMetaByGroup: {},
        groupTaskCommentsByTask: {},
        activeGroupTasksSubGroupId: null,
        groupTaskCloseGuard: null,
        groupTaskForceCloseBusy: false,
        groupTaskCloseGuardError: null,
      } as Partial<T>)
    },
  }
}
