// Wave 3.2B-1 Persistent 4-State Group Tasks Drawer (D31 + D37 neutral + D42-2 live projection).
// Single authoritative source via groupTasksSlice (ListGroupTasks / CreateGroupTask / StreamTopic::GroupTasks).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, LocateFixed, MessageCircle, Plus, RefreshCw, Square, X } from 'lucide-react'
import type {
  ActiveRunEntry,
  Bot,
  Group,
  GroupTask,
  GroupTaskId,
  GroupTaskPriority,
  GroupTaskStatus,
  SessionId,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'
import { GroupTaskCloseGuardDialog } from '@/components/views/GroupTaskCloseGuardDialog'
import { GroupTaskDetailPane } from './GroupTaskDetailPane'

const UNASSIGNED = '__unassigned__'

type VisualBucketKey = 'in_progress' | 'waiting' | 'needs_you' | 'planned' | 'closed'

const BUCKET_ORDER: VisualBucketKey[] = ['in_progress', 'waiting', 'needs_you', 'planned', 'closed']

function bucketForStatus(status: GroupTaskStatus): VisualBucketKey {
  if (status === 'in_progress') return 'in_progress'
  if (status === 'waiting') return 'waiting'
  if (status === 'needs_you') return 'needs_you'
  if (status === 'planned') return 'planned'
  return 'closed'
}

function formatElapsed(startedAtMs?: number | null, nowMs?: number): string {
  if (!startedAtMs) return ''
  const secs = Math.max(0, Math.floor(((nowMs ?? Date.now()) - startedAtMs) / 1000))
  const mins = Math.floor(secs / 60)
  const rem = secs % 60
  if (mins >= 60) {
    const hrs = Math.floor(mins / 60)
    return `${hrs}h ${mins % 60}m`
  }
  return mins > 0 ? `${mins}m ${String(rem).padStart(2, '0')}s` : `${rem}s`
}

function StatusMicroDot({ status }: { status: GroupTaskStatus }) {
  if (status === 'in_progress') {
    return <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-accent-strong" />
  }
  if (status === 'waiting') {
    return <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-orange/70 ring-1 ring-orange" />
  }
  if (status === 'needs_you') {
    return <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-orange" />
  }
  if (status === 'planned') {
    return <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-transparent ring-1 ring-ink-3" />
  }
  if (status === 'done') {
    return <Check aria-hidden className="mt-0.5 size-3 shrink-0 text-ink-3" />
  }
  return <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-ink-3" />
}

function GroupTasksDrawerContent({
  group,
  sessionId,
  memberBots,
  onClose,
}: {
  group: Group
  sessionId: SessionId
  memberBots: Bot[]
  onClose: () => void
}) {
  const { t } = useTranslation()
  const resolveAvatar = useAvatarResolver(
    useMemo(() => memberBots.map((b) => b.avatar?.hash), [memberBots]),
  )
  const groupTasksById = useAppStore((s) => s.groupTasksById)
  const taskIds = useAppStore((s) => s.groupTaskIdsByGroup[group.group_id])
  const listMeta = useAppStore((s) => s.groupTaskMetaByGroup[group.group_id])
  const listGroupTasks = useAppStore((s) => s.listGroupTasks)
  const createGroupTask = useAppStore((s) => s.createGroupTask)
  const subscribeGroupTasks = useAppStore((s) => s.subscribeGroupTasks)
  const unsubscribeGroupTasks = useAppStore((s) => s.unsubscribeGroupTasks)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const jumpToActiveRun = useAppStore((s) => s.jumpToActiveRun)
  const stopActiveRun = useAppStore((s) => s.stopActiveRun)
  const groupTaskCloseGuard = useAppStore((s) => s.groupTaskCloseGuard)
  const groupTaskForceCloseBusy = useAppStore((s) => s.groupTaskForceCloseBusy)
  const groupTaskCloseGuardError = useAppStore((s) => s.groupTaskCloseGuardError)
  const forceCloseGroupTask = useAppStore((s) => s.forceCloseGroupTask)
  const dismissGroupTaskCloseGuard = useAppStore((s) => s.dismissGroupTaskCloseGuard)
  const closeGuardForGroup =
    groupTaskCloseGuard !== null && groupTaskCloseGuard.task.group_id === group.group_id
      ? groupTaskCloseGuard
      : null

  const drawerRef = useRef<HTMLDivElement | null>(null)
  const [includeClosed, setIncludeClosed] = useState(false)
  const [creating, setCreating] = useState(false)
  const [selectedTaskId, setSelectedTaskId] = useState<GroupTaskId | null>(null)
  const [confirmStopTaskId, setConfirmStopTaskId] = useState<GroupTaskId | null>(null)
  const [newTitle, setNewTitle] = useState('')
  const [newDoneMeans, setNewDoneMeans] = useState('')
  const newDoneMeansRef = useRef<HTMLInputElement | null>(null)
  const [newPriority, setNewPriority] = useState<GroupTaskPriority>('medium')
  const [newStatus, setNewStatus] = useState<GroupTaskStatus>('planned')
  const [newOwner, setNewOwner] = useState<string>(memberBots[0]?.bot_id ?? UNASSIGNED)
  const [creatingBusy, setCreatingBusy] = useState(false)
  const [nowMs, setNowMs] = useState(() => Date.now())

  useEffect(() => {
    void listGroupTasks(group.group_id, { includeClosed })
  }, [group.group_id, includeClosed, listGroupTasks])

  useEffect(() => {
    void subscribeGroupTasks(group.group_id)
    return () => {
      void unsubscribeGroupTasks()
    }
  }, [group.group_id, subscribeGroupTasks, unsubscribeGroupTasks])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return
      if (closeGuardForGroup !== null) return
      if (e.key === 'Escape') {
        if (selectedTaskId) {
          setSelectedTaskId(null)
        } else {
          onClose()
        }
      }
    }
    const onPointerDown = (e: PointerEvent) => {
      if (closeGuardForGroup !== null) return
      const target = e.target as Element | null
      if (!target) return
      if (drawerRef.current?.contains(target)) return
      if (target.closest('[data-group-tasks-trigger]')) return
      if (target.closest('[data-slot="styled-select-menu"], [role="listbox"]')) return
      if (target.closest('[data-slot="group-task-close-guard-dialog"], [role="dialog"]')) return
      onClose()
    }
    window.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
    }
  }, [selectedTaskId, onClose, closeGuardForGroup])

  const tasks = useMemo(() => {
    const ids = taskIds ?? []
    return ids.map((id) => groupTasksById[id]).filter((tk): tk is GroupTask => Boolean(tk))
  }, [taskIds, groupTasksById])

  const activeRunByTaskId = useMemo(() => {
    const map = new Map<GroupTaskId, ActiveRunEntry>()
    for (const run of activeRuns) {
      if (run.group_task_id) {
        map.set(run.group_task_id, run)
      }
    }
    for (const tk of tasks) {
      if (tk.status !== 'in_progress' || map.has(tk.task_id)) continue
      const match = activeRuns.find(
        (r) =>
          (r.group_id === group.group_id || r.session_id === sessionId) &&
          (tk.owner_bot_id ? r.bot_id === tk.owner_bot_id : true),
      )
      if (match) map.set(tk.task_id, match)
    }
    return map
  }, [activeRuns, tasks, group.group_id, sessionId])

  const hasActiveTimer = useMemo(
    () => tasks.some((tk) => tk.status === 'in_progress' && tk.started_at_ms != null) || activeRunByTaskId.size > 0,
    [tasks, activeRunByTaskId],
  )

  useEffect(() => {
    if (!hasActiveTimer) return
    const timerId = setInterval(() => {
      setNowMs(Date.now())
    }, 1000)
    return () => clearInterval(timerId)
  }, [hasActiveTimer])

  const grouped = useMemo(() => {
    const buckets: Record<VisualBucketKey, GroupTask[]> = {
      in_progress: [],
      waiting: [],
      needs_you: [],
      planned: [],
      closed: [],
    }
    for (const tk of tasks) {
      buckets[bucketForStatus(tk.status)].push(tk)
    }
    return buckets
  }, [tasks])

  const selectedTask = selectedTaskId ? groupTasksById[selectedTaskId] ?? null : null
  const totalCount = listMeta?.totalCount ?? tasks.length
  const hasMore = listMeta?.hasMore ?? false
  const loading = listMeta?.loading ?? false

  const handleCreate = async () => {
    const trimmed = newTitle.trim()
    if (!trimmed) return
    setCreatingBusy(true)
    try {
      const created = await createGroupTask({
        groupId: group.group_id,
        sessionId,
        title: trimmed,
        doneMeans: newDoneMeans.trim(),
        status: newStatus,
        priority: newPriority,
        ownerBotId: newOwner === UNASSIGNED ? null : newOwner,
      })
      if (created) {
        setNewTitle('')
        setNewDoneMeans('')
        setCreating(false)
      }
    } finally {
      setCreatingBusy(false)
    }
  }

  const botName = (id?: string | null) =>
    id ? memberBots.find((b) => b.bot_id === id)?.display_name ?? id : t('group.taskUnassigned')

  return (
    <div
      ref={drawerRef}
      role="dialog"
      aria-label={t('group.tasksTitle')}
      data-slot="group-tasks-drawer"
      className="hx-reveal fixed top-12 right-4 bottom-4 z-50 flex w-[410px] max-w-[calc(100vw-32px)] flex-col overflow-hidden rounded-[var(--r-panel)] bg-surface shadow-[var(--shadow-overlay)] ring-1 ring-line"
    >
      {selectedTask ? (
        <GroupTaskDetailPane
          key={selectedTask.task_id}
          task={selectedTask}
          memberBots={memberBots}
          activeRun={activeRunByTaskId.get(selectedTask.task_id) ?? null}
          onBack={() => setSelectedTaskId(null)}
          onClose={onClose}
        />
      ) : (
        <>
          {/* Drawer Header */}
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-line-soft px-3.5 py-2.5">
            <div className="flex min-w-0 items-center gap-2">
              <span className="truncate text-[13px] font-semibold text-ink">{t('group.tasksTitle')}</span>
              <span
                data-group-tasks-total-count
                className="inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-inset px-1.5 font-mono text-[10.5px] font-medium text-ink-2 tabular-nums ring-1 ring-line-soft"
              >
                {totalCount}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                data-group-tasks-refresh
                aria-label={t('common.refresh')}
                title={t('common.refresh')}
                onClick={() => void listGroupTasks(group.group_id, { includeClosed })}
                className="hx-focus inline-flex size-7 cursor-pointer items-center justify-center rounded-[6px] text-ink-2 hover:bg-hover hover:text-ink"
              >
                <RefreshCw className={loading ? 'size-3.5 animate-spin' : 'size-3.5'} />
              </button>
              <Button
                size="xs"
                variant={creating ? 'default' : 'ink'}
                data-group-tasks-new-toggle
                onClick={() => setCreating((v) => !v)}
              >
                <Plus className="size-3" />
                {t('group.taskNewButton')}
              </Button>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={onClose}
                className="hx-focus inline-flex size-7 cursor-pointer items-center justify-center rounded-[6px] text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3.5" />
              </button>
            </div>
          </div>

          {/* Filter Strip */}
          <div className="flex shrink-0 items-center justify-between border-b border-line-soft bg-page/50 px-3.5 py-1.5 text-[11px]">
            <span className="truncate text-ink-3">{group.display_name}</span>
            <label className="inline-flex cursor-pointer items-center gap-1.5 text-ink-2 select-none">
              <input
                type="checkbox"
                data-group-tasks-include-closed
                checked={includeClosed}
                onChange={(e) => setIncludeClosed(e.target.checked)}
                className="accent-[var(--accent-strong)]"
              />
              <span>{t('group.taskIncludeClosed')}</span>
            </label>
          </div>

          {/* Inline Create Form */}
          {creating && (
            <form
              data-slot="group-task-create-form"
              onSubmit={(e) => {
                e.preventDefault()
                void handleCreate()
              }}
              className="flex shrink-0 flex-col gap-2 border-b border-line-soft bg-inset/60 p-3"
            >
              <Input
                autoFocus
                data-task-create-title
                value={newTitle}
                onChange={(e) => setNewTitle(e.target.value)}
                placeholder={t('group.taskTitlePlaceholder')}
                className="h-7.5 text-[12px]"
              />
              <div className="relative">
                <Input
                  ref={newDoneMeansRef}
                  data-task-create-done-means
                  value={newDoneMeans}
                  onChange={(e) => setNewDoneMeans(e.target.value)}
                  placeholder={t('group.taskDoneMeansPlaceholder')}
                  className="h-7.5 pr-8 text-[11.5px]"
                />
                <VoiceDictationControl
                  id={`group-task-create-desc-${group.group_id}`}
                  variant="compact-inline"
                  value={newDoneMeans}
                  onChange={setNewDoneMeans}
                  inputRef={newDoneMeansRef}
                />
              </div>
              <div className="grid grid-cols-3 gap-1.5">
                <StyledSelect
                  size="xs"
                  variant="surface"
                  aria-label={t('group.taskStatusLabel')}
                  data-task-create-status
                  value={newStatus}
                  options={[
                    { value: 'planned', label: t('group.taskStatus.planned') },
                    { value: 'in_progress', label: t('group.taskStatus.in_progress') },
                    { value: 'waiting', label: t('group.taskStatus.waiting') },
                    { value: 'needs_you', label: t('group.taskStatus.needs_you') },
                  ]}
                  onValueChange={(val) => setNewStatus(val as GroupTaskStatus)}
                />
                <StyledSelect
                  size="xs"
                  variant="surface"
                  aria-label={t('group.taskPriorityLabel')}
                  data-task-create-priority
                  value={newPriority}
                  options={[
                    { value: 'high', label: t('group.taskPriority.high') },
                    { value: 'medium', label: t('group.taskPriority.medium') },
                    { value: 'low', label: t('group.taskPriority.low') },
                  ]}
                  onValueChange={(val) => setNewPriority(val as GroupTaskPriority)}
                />
                <StyledSelect
                  size="xs"
                  variant="surface"
                  aria-label={t('group.taskOwnerLabel')}
                  data-task-create-owner
                  value={newOwner}
                  options={[
                    { value: UNASSIGNED, label: t('group.taskUnassigned') },
                    ...memberBots.map((b) => ({ value: b.bot_id, label: b.display_name })),
                  ]}
                  onValueChange={setNewOwner}
                />
              </div>
              <div className="flex justify-end gap-1.5">
                <Button size="xs" variant="ghost" type="button" onClick={() => setCreating(false)}>
                  {t('common.cancel')}
                </Button>
                <Button
                  size="xs"
                  variant="ink"
                  type="submit"
                  loading={creatingBusy}
                  disabled={!newTitle.trim()}
                  data-task-create-submit
                >
                  {t('group.taskCreateSubmit')}
                </Button>
              </div>
            </form>
          )}

          {/* 4-State Task Board Body */}
          <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
            {tasks.length === 0 && !loading ? (
              <div className="rounded-[var(--r-sm)] bg-inset px-3 py-6 text-center text-[12px] text-ink-3">
                {t('group.tasksEmpty')}
              </div>
            ) : (
              BUCKET_ORDER.map((bucket) => {
                const items = grouped[bucket]
                if (items.length === 0) return null
                return (
                  <section key={bucket} data-task-bucket={bucket} className="flex flex-col gap-1.5">
                    <div className="flex items-center justify-between rounded-[6px] bg-inset px-2 py-1 text-[11px] font-semibold text-ink-2">
                      <span>{t(`group.taskBucket.${bucket}`)}</span>
                      <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">{items.length}</span>
                    </div>
                    {items.map((tk) => {
                      const isNeedsYou = tk.status === 'needs_you'
                      const matchedRun = activeRunByTaskId.get(tk.task_id) ?? null
                      const ownerBot = memberBots.find((b) => b.bot_id === (matchedRun?.bot_id ?? tk.owner_bot_id)) ?? null
                      const effectiveStartedMs = matchedRun?.started_at_ms ?? tk.started_at_ms
                      const liveToolText =
                        matchedRun?.current_tool_name ??
                        (matchedRun ? t(`activeRuns.phase.${matchedRun.phase}`) : null) ??
                        tk.active_tool_summary
                      const hasLiveProjection =
                        tk.status === 'in_progress' && Boolean(matchedRun || tk.active_tool_summary || tk.started_at_ms)
                      const confirmingStop = confirmStopTaskId === tk.task_id && Boolean(matchedRun)
                      return (
                        <div
                          key={tk.task_id}
                          data-group-task-card={tk.task_id}
                          onClick={() => setSelectedTaskId(tk.task_id)}
                          className={[
                            'group/task flex w-full cursor-pointer flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5 text-left ring-1 ring-line-soft transition-colors hover:bg-hover',
                            isNeedsYou ? 'border-l-2 border-l-[var(--orange)] pl-3' : '',
                          ].join(' ')}
                        >
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation()
                              setSelectedTaskId(tk.task_id)
                            }}
                            className="hx-focus flex w-full cursor-pointer flex-col gap-1.5 text-left"
                          >
                            <div className="flex items-start justify-between gap-2">
                              <div className="flex min-w-0 items-start gap-2">
                                <StatusMicroDot status={tk.status} />
                                <span className="line-clamp-2 text-[12.5px] leading-snug font-medium text-ink">
                                  {tk.title}
                                </span>
                              </div>
                              {tk.priority && (
                                <span className="shrink-0 rounded bg-surface px-1.5 py-0.5 font-mono text-[10px] text-ink-3 uppercase ring-1 ring-line-soft">
                                  {t(`group.taskPriority.${tk.priority}`)}
                                </span>
                              )}
                            </div>

                            {hasLiveProjection && (
                              <div
                                data-task-live-projection={tk.task_id}
                                className="flex items-center justify-between gap-2 rounded-[6px] bg-surface/80 px-2 py-1 text-[11px] text-ink-2 ring-1 ring-line-soft"
                              >
                                <div className="flex min-w-0 items-center gap-1.5">
                                  {ownerBot && (
                                    <BotAvatarWithPresence
                                      id={ownerBot.bot_id}
                                      name={ownerBot.display_name}
                                      colorToken={ownerBot.color_token}
                                      customAvatar={resolveAvatar('bot', ownerBot.bot_id, ownerBot.avatar?.hash)}
                                      status="working"
                                      variant="list"
                                      cutoutBg="surface"
                                    />
                                  )}
                                  <span className="min-w-0 truncate" title={liveToolText ?? t('group.taskStatus.in_progress')}>
                                    {liveToolText ?? t('group.taskStatus.in_progress')}
                                  </span>
                                </div>
                                {effectiveStartedMs != null && (
                                  <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
                                    {formatElapsed(effectiveStartedMs, nowMs)}
                                  </span>
                                )}
                              </div>
                            )}
                          </button>

                          <div className="flex items-center justify-between gap-2 pl-3.5 text-[11px] text-ink-3">
                            <span className="truncate">{botName(matchedRun?.bot_id ?? tk.owner_bot_id)}</span>
                            <div className="flex shrink-0 items-center gap-1.5">
                              {matchedRun && (
                                <>
                                  <button
                                    type="button"
                                    data-task-jump-run={tk.task_id}
                                    aria-label={t('activeRuns.locateMessage')}
                                    title={t('activeRuns.locateMessage')}
                                    onClick={(e) => {
                                      e.stopPropagation()
                                      void jumpToActiveRun(matchedRun)
                                      onClose()
                                    }}
                                    className="hx-focus inline-flex h-5 cursor-pointer items-center gap-1 rounded px-1.5 text-[10.5px] text-ink-2 hover:bg-hover-2 hover:text-ink"
                                  >
                                    <LocateFixed className="size-3" />
                                    <span className="truncate">{t('activeRuns.locateMessage')}</span>
                                  </button>
                                  <button
                                    type="button"
                                    data-task-stop-run={tk.task_id}
                                    aria-label={t('activeRuns.stopTask')}
                                    title={t('activeRuns.stopTask')}
                                    onClick={(e) => {
                                      e.stopPropagation()
                                      if (confirmingStop) {
                                        setConfirmStopTaskId(null)
                                        void stopActiveRun(matchedRun.session_id)
                                      } else {
                                        setConfirmStopTaskId(tk.task_id)
                                      }
                                    }}
                                    onBlur={() => {
                                      if (confirmingStop) setConfirmStopTaskId(null)
                                    }}
                                    className={[
                                      'hx-focus inline-flex h-5 cursor-pointer items-center gap-1 rounded px-1.5 text-[10.5px] transition-colors',
                                      confirmingStop
                                        ? 'bg-red-tint font-medium text-red-ink ring-1 ring-line-soft'
                                        : 'text-ink-3 hover:bg-hover-2 hover:text-red-ink',
                                    ].join(' ')}
                                  >
                                    <Square className="size-2.5 fill-current" />
                                    <span>{confirmingStop ? t('activeRuns.confirmStopShort') : t('activeRuns.stopTask')}</span>
                                  </button>
                                </>
                              )}
                              <span className="inline-flex shrink-0 items-center gap-1 font-mono tabular-nums">
                                <MessageCircle className="size-3" />
                                {tk.comment_count ?? 0}
                              </span>
                            </div>
                          </div>
                        </div>
                      )
                    })}
                  </section>
                )
              })
            )}

            {hasMore && (
              <Button
                size="xs"
                variant="ghost"
                loading={loading}
                data-group-tasks-load-more
                onClick={() =>
                  void listGroupTasks(group.group_id, {
                    includeClosed,
                    offset: tasks.length,
                    append: true,
                  })
                }
              >
                {t('group.taskLoadMore')}
              </Button>
            )}
          </div>
        </>
      )}

      <GroupTaskCloseGuardDialog
        open={closeGuardForGroup !== null}
        task={closeGuardForGroup?.task ?? null}
        targetStatus={closeGuardForGroup?.targetStatus ?? 'done'}
        reasons={closeGuardForGroup?.reasons ?? []}
        actor="human"
        busy={groupTaskForceCloseBusy}
        errorMessage={groupTaskCloseGuardError}
        onForceClose={(reason, actor) => {
          if (!closeGuardForGroup) return
          return forceCloseGroupTask({
            taskId: closeGuardForGroup.task.task_id,
            expectedRev: closeGuardForGroup.task.rev,
            targetStatus: closeGuardForGroup.targetStatus,
            forceReason: reason,
            actor,
          })
        }}
        onDismiss={dismissGroupTaskCloseGuard}
      />
    </div>
  )
}

export function GroupTasksDrawer({
  open,
  group,
  sessionId,
  memberBots,
  onClose,
}: {
  open: boolean
  group: Group
  sessionId: SessionId
  memberBots: Bot[]
  onClose: () => void
}) {
  if (!open) return null
  return (
    <GroupTasksDrawerContent
      key={group.group_id}
      group={group}
      sessionId={sessionId}
      memberBots={memberBots}
      onClose={onClose}
    />
  )
}
