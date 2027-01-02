// Wave 3.2B-1 Persistent Group Task Detail & Comments Pane (D37 neutral + D40).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowLeft, Check, FileCode2, LocateFixed, MessageCircle, Pencil, Reply, Square, Trash2, X } from 'lucide-react'
import type {
  ActiveRunEntry,
  Bot,
  GroupTask,
  GroupTaskCommentId,
  GroupTaskPriority,
  GroupTaskStatus,
  OptionalStringPatch,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

const UNASSIGNED = '__unassigned__'
const FORCED_CLOSE_AUDIT_PREFIX = 'Forced close — '

// oxlint-disable-next-line react/only-export-components
export function formatTaskCommentBody(
  body: string,
  t: (key: string, opts?: Record<string, string>) => string,
): string {
  return body.startsWith(FORCED_CLOSE_AUDIT_PREFIX)
    ? t('group.taskForcedCloseAudit', { reason: body.slice(FORCED_CLOSE_AUDIT_PREFIX.length) })
    : body
}

function formatCommentAuthorDisplay(authorDisplay: string, t: (key: string) => string): string {
  if (authorDisplay === 'User') return t('common.you')
  if (authorDisplay === 'System') return t('group.commentAuthorSystem')
  return authorDisplay
}

function formatTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

export function GroupTaskDetailPane({
  task,
  memberBots,
  activeRun = null,
  onBack,
  onClose,
}: {
  task: GroupTask
  memberBots: Bot[]
  activeRun?: ActiveRunEntry | null
  onBack: () => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const getGroupTask = useAppStore((s) => s.getGroupTask)
  const updateGroupTask = useAppStore((s) => s.updateGroupTask)
  const addGroupTaskComment = useAppStore((s) => s.addGroupTaskComment)
  const deleteGroupTask = useAppStore((s) => s.deleteGroupTask)
  const jumpToActiveRun = useAppStore((s) => s.jumpToActiveRun)
  const stopActiveRun = useAppStore((s) => s.stopActiveRun)
  const commentState = useAppStore((s) => s.groupTaskCommentsByTask[task.task_id])
  const [confirmStopRun, setConfirmStopRun] = useState(false)
  const [nowMs, setNowMs] = useState(() => Date.now())

  useEffect(() => {
    if (!activeRun) return
    const id = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(id)
  }, [activeRun])

  const [editingTitle, setEditingTitle] = useState(false)
  const [titleDraft, setTitleDraft] = useState(task.title)
  const cancellingTitleRef = useRef(false)
  const [editingDoneMeans, setEditingDoneMeans] = useState(false)
  const [doneMeansDraft, setDoneMeansDraft] = useState(task.done_means ?? '')
  const doneMeansRef = useRef<HTMLTextAreaElement | null>(null)
  const commentInputRef = useRef<HTMLInputElement | null>(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const [commentBody, setCommentBody] = useState('')
  const [replyToId, setReplyToId] = useState<GroupTaskCommentId | null>(null)
  const [submittingComment, setSubmittingComment] = useState(false)

  useEffect(() => {
    void getGroupTask(task.task_id)
  }, [task.task_id, getGroupTask])

  const comments = commentState?.comments ?? []
  const hasMoreComments = commentState?.hasMore ?? false
  const loadingComments = commentState?.loading ?? false

  const statusOptions = [
    { value: 'in_progress', label: t('group.taskStatus.in_progress') },
    { value: 'waiting', label: t('group.taskStatus.waiting') },
    { value: 'needs_you', label: t('group.taskStatus.needs_you') },
    { value: 'planned', label: t('group.taskStatus.planned') },
    { value: 'done', label: t('group.taskStatus.done') },
    { value: 'cancelled', label: t('group.taskStatus.cancelled') },
  ]

  const priorityOptions = [
    { value: 'high', label: t('group.taskPriority.high') },
    { value: 'medium', label: t('group.taskPriority.medium') },
    { value: 'low', label: t('group.taskPriority.low') },
  ]

  const ownerOptions = [
    { value: UNASSIGNED, label: t('group.taskUnassigned') },
    ...memberBots.map((b) => ({ value: b.bot_id, label: b.display_name })),
  ]

  const commitTitle = async () => {
    if (cancellingTitleRef.current) {
      cancellingTitleRef.current = false
      setEditingTitle(false)
      return
    }
    const trimmed = titleDraft.trim()
    setEditingTitle(false)
    if (trimmed && trimmed !== task.title) {
      await updateGroupTask({ taskId: task.task_id, expectedRev: task.rev, title: trimmed })
    }
  }

  const commitDoneMeans = async () => {
    setEditingDoneMeans(false)
    if (doneMeansDraft !== (task.done_means ?? '')) {
      await updateGroupTask({ taskId: task.task_id, expectedRev: task.rev, doneMeans: doneMeansDraft })
    }
  }

  const handleOwnerChange = async (val: string) => {
    const patch: OptionalStringPatch = val === UNASSIGNED ? { op: 'clear' } : { op: 'set', value: val }
    await updateGroupTask({ taskId: task.task_id, expectedRev: task.rev, ownerBotId: patch })
  }

  const handleDelete = async () => {
    setDeleting(true)
    try {
      const ok = await deleteGroupTask(task.task_id, task.rev)
      if (ok) onBack()
    } finally {
      setDeleting(false)
      setConfirmDelete(false)
    }
  }

  const handleSubmitComment = async () => {
    const trimmed = commentBody.trim()
    if (!trimmed) return
    setSubmittingComment(true)
    try {
      const created = await addGroupTaskComment(task.task_id, trimmed, replyToId)
      if (created) {
        setCommentBody('')
        setReplyToId(null)
      }
    } finally {
      setSubmittingComment(false)
    }
  }

  const replyTarget = replyToId ? comments.find((c) => c.comment_id === replyToId) ?? null : null

  return (
    <div data-slot="group-task-detail" className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* Header */}
      <div className="flex shrink-0 items-center justify-between gap-1.5 border-b border-line-soft px-3 py-2">
        <button
          type="button"
          data-task-detail-back
          onClick={onBack}
          className="hx-focus inline-flex h-7 cursor-pointer items-center gap-1 rounded-[7px] px-2 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
        >
          <ArrowLeft className="size-3.5" />
          <span>{t('group.taskBackToList')}</span>
        </button>

        <div className="flex items-center gap-1.5">
          <StyledSelect
            size="xs"
            variant="surface"
            align="right"
            aria-label={t('group.taskStatusLabel')}
            data-task-detail-status
            value={task.status}
            options={statusOptions}
            onValueChange={(val) =>
              void updateGroupTask({
                taskId: task.task_id,
                expectedRev: task.rev,
                status: val as GroupTaskStatus,
              })
            }
            className="w-[126px]"
          />
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={onClose}
            className="hx-focus cursor-pointer rounded-[6px] p-1 text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3.5" />
          </button>
        </div>
      </div>

      {/* Scrollable Body */}
      <div className="flex min-h-0 flex-1 flex-col gap-3.5 overflow-y-auto px-3.5 py-3">
        {activeRun && (
          <div
            data-slot="group-task-active-run-bar"
            className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <span aria-hidden="true" className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-accent-strong" />
              <span
                className="min-w-0 truncate font-mono text-[11px] text-ink"
                title={activeRun.current_tool_name ?? t(`activeRuns.phase.${activeRun.phase}`)}
              >
                {activeRun.current_tool_name ?? t(`activeRuns.phase.${activeRun.phase}`)}
              </span>
              <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
                {(() => {
                  const s = Math.max(0, Math.floor((nowMs - activeRun.started_at_ms) / 1000))
                  return `${String(Math.floor(s / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`
                })()}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                size="xs"
                variant="ghost"
                data-task-detail-locate-run
                onClick={() => {
                  void jumpToActiveRun(activeRun)
                  onClose()
                }}
              >
                <LocateFixed className="size-3" />
                <span>{t('activeRuns.locateMessage')}</span>
              </Button>
              <Button
                size="xs"
                variant={confirmStopRun ? 'danger' : 'ghost'}
                data-task-detail-stop-run
                onClick={() => {
                  if (confirmStopRun) {
                    setConfirmStopRun(false)
                    void stopActiveRun(activeRun.session_id)
                  } else {
                    setConfirmStopRun(true)
                  }
                }}
              >
                <Square className="size-2.5 fill-current" />
                <span>{confirmStopRun ? t('activeRuns.confirmStopShort') : t('activeRuns.stopTask')}</span>
              </Button>
            </div>
          </div>
        )}
        {/* Editable Title */}
        <div>
          {editingTitle ? (
            <form
              onSubmit={(e) => {
                e.preventDefault()
                void commitTitle()
              }}
            >
              <Input
                autoFocus
                data-task-title-input
                value={titleDraft}
                onChange={(e) => {
                  cancellingTitleRef.current = false
                  setTitleDraft(e.target.value)
                }}
                onBlur={() => void commitTitle()}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    e.nativeEvent.stopPropagation?.()
                    cancellingTitleRef.current = true
                    setTitleDraft(task.title)
                    setEditingTitle(false)
                  }
                }}
                className="h-8 text-[13.5px] font-semibold"
              />
            </form>
          ) : (
            <div className="group/t flex items-start justify-between gap-2">
              <h3 className="text-[14px] leading-snug font-semibold text-ink">{task.title}</h3>
              <button
                type="button"
                data-task-edit-title-btn
                aria-label={t('group.taskEditTitle')}
                onClick={() => {
                  cancellingTitleRef.current = false
                  setTitleDraft(task.title)
                  setEditingTitle(true)
                }}
                className="hx-focus shrink-0 cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <Pencil className="size-3" />
              </button>
            </div>
          )}

          {/* Meta Controls: Owner + Priority + Rev */}
          <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
            <StyledSelect
              size="xs"
              variant="surface"
              aria-label={t('group.taskOwnerLabel')}
              data-task-detail-owner
              value={task.owner_bot_id ?? UNASSIGNED}
              options={ownerOptions}
              onValueChange={(val) => void handleOwnerChange(val)}
              className="max-w-[155px]"
            />
            <StyledSelect
              size="xs"
              variant="surface"
              aria-label={t('group.taskPriorityLabel')}
              data-task-detail-priority
              value={task.priority ?? 'medium'}
              options={priorityOptions}
              onValueChange={(val) =>
                void updateGroupTask({
                  taskId: task.task_id,
                  expectedRev: task.rev,
                  priority: val as GroupTaskPriority,
                })
              }
              className="w-[104px]"
            />
            <span className="ml-auto font-mono text-[10.5px] text-ink-3 tabular-nums">
              rev {task.rev}
            </span>
          </div>
        </div>

        {/* Done Means */}
        <div className="rounded-[var(--r-sm)] bg-inset p-2.5 ring-1 ring-line-soft">
          <div className="mb-1 flex items-center justify-between">
            <span className="text-[11px] font-semibold text-ink-2">{t('group.taskDoneMeans')}</span>
            {!editingDoneMeans && (
              <button
                type="button"
                data-task-edit-done-means-btn
                onClick={() => {
                  setDoneMeansDraft(task.done_means ?? '')
                  setEditingDoneMeans(true)
                }}
                className="cursor-pointer rounded px-1.5 py-0.5 text-[10.5px] text-ink-3 hover:bg-hover hover:text-ink"
              >
                {t('common.edit')}
              </button>
            )}
          </div>
          {editingDoneMeans ? (
            <div className="flex flex-col gap-1.5">
              <div className="relative">
                <textarea
                  ref={doneMeansRef}
                  autoFocus
                  rows={3}
                  data-task-done-means-input
                  value={doneMeansDraft}
                  onChange={(e) => setDoneMeansDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') {
                      e.preventDefault()
                      e.stopPropagation()
                      e.nativeEvent.stopPropagation?.()
                      setDoneMeansDraft(task.done_means ?? '')
                      setEditingDoneMeans(false)
                    }
                  }}
                  className="w-full rounded-[var(--r-xs)] bg-surface p-2 pb-8 text-[12px] text-ink ring-1 ring-line outline-none focus:ring-[var(--accent)]"
                />
                <VoiceDictationControl
                  id={`group-task-done-means-${task.task_id}`}
                  variant="compact-inline"
                  value={doneMeansDraft}
                  onChange={setDoneMeansDraft}
                  inputRef={doneMeansRef}
                />
              </div>
              <div className="flex justify-end gap-1.5">
                <Button size="xs" variant="ghost" onClick={() => setEditingDoneMeans(false)}>
                  {t('common.cancel')}
                </Button>
                <Button size="xs" variant="default" data-task-save-done-means-btn onClick={() => void commitDoneMeans()}>
                  <Check className="size-3" />
                  {t('common.save')}
                </Button>
              </div>
            </div>
          ) : (
            <p className="text-[12px] leading-relaxed text-ink-2">
              {task.done_means?.trim() ? task.done_means : t('group.taskDoneMeansEmpty')}
            </p>
          )}
        </div>

        {/* Linked Relative Paths */}
        {task.linked_rel_paths && task.linked_rel_paths.length > 0 && (
          <div>
            <div className="mb-1.5 text-[11px] font-semibold text-ink-2">{t('group.taskLinkedFiles')}</div>
            <div className="flex flex-wrap gap-1.5">
              {task.linked_rel_paths.map((relPath) => (
                <span
                  key={relPath}
                  className="inline-flex max-w-full items-center gap-1 rounded-[6px] bg-inset px-2 py-0.5 font-mono text-[11px] text-ink-2 ring-1 ring-line-soft"
                >
                  <FileCode2 className="size-3 shrink-0 text-ink-3" />
                  <span className="truncate">{relPath}</span>
                </span>
              ))}
            </div>
          </div>
        )}

        {/* Comments Stream */}
        <div className="border-t border-line-soft pt-3">
          <div className="mb-2 flex items-center justify-between text-[11px] font-semibold text-ink-2">
            <span className="inline-flex items-center gap-1">
              <MessageCircle className="size-3" />
              {t('group.taskCommentsTitle')}
            </span>
            <span className="font-mono text-ink-3 tabular-nums">{comments.length}</span>
          </div>

          <div className="flex flex-col gap-2" data-slot="group-task-comments">
            {comments.length === 0 && !loadingComments ? (
              <div className="rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
                {t('group.taskCommentsEmpty')}
              </div>
            ) : (
              comments.map((cmt) => {
                const roleLabel =
                  cmt.author_kind === 'bot'
                    ? t('group.commentAuthorBot')
                    : cmt.author_kind === 'system'
                      ? t('group.commentAuthorSystem')
                      : t('group.commentAuthorUser')
                return (
                  <div
                    key={cmt.comment_id}
                    data-task-comment={cmt.comment_id}
                    className="rounded-[var(--r-sm)] bg-inset p-2.5 text-[12px] ring-1 ring-line-soft"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="truncate font-medium text-ink">
                          {formatCommentAuthorDisplay(cmt.author_display, t)}
                        </span>
                        <Badge variant="neutral" className="h-[18px] px-1.5 text-[10px]">
                          <Dot tone={cmt.author_kind === 'bot' ? 'info' : 'neutral'} />
                          {roleLabel}
                        </Badge>
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <span className="font-mono text-[10px] text-ink-3 tabular-nums">
                          {formatTime(cmt.created_at_ms)}
                        </span>
                        <button
                          type="button"
                          onClick={() => setReplyToId(cmt.comment_id)}
                          aria-label={t('chat.quickReply')}
                          className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
                        >
                          <Reply className="size-3" />
                        </button>
                      </div>
                    </div>
                    <p className="mt-1.5 whitespace-pre-wrap text-[12px] leading-relaxed text-ink">
                      {formatTaskCommentBody(cmt.body, t)}
                    </p>
                  </div>
                )
              })
            )}
            {hasMoreComments && (
              <Button
                size="xs"
                variant="ghost"
                loading={loadingComments}
                data-task-load-more-comments
                onClick={() => void getGroupTask(task.task_id, { commentOffset: comments.length, append: true })}
              >
                {t('group.taskLoadMoreComments')}
              </Button>
            )}
          </div>
        </div>

        {/* Danger Zone: Delete Task */}
        <div className="border-t border-line-soft pt-2.5">
          {confirmDelete ? (
            <div className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-2 text-[11.5px]">
              <span className="text-ink-2">{t('group.taskDeleteConfirm')}</span>
              <div className="flex shrink-0 items-center gap-1.5">
                <Button size="xs" variant="ghost" onClick={() => setConfirmDelete(false)}>
                  {t('common.cancel')}
                </Button>
                <Button
                  size="xs"
                  variant="danger"
                  loading={deleting}
                  data-task-delete-confirm-btn
                  onClick={() => void handleDelete()}
                >
                  {t('common.delete')}
                </Button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              data-task-delete-btn
              onClick={() => setConfirmDelete(true)}
              className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-[7px] px-2 py-1 text-[11.5px] text-red-ink hover:bg-hover"
            >
              <Trash2 className="size-3.5" />
              <span>{t('group.taskDeleteAction')}</span>
            </button>
          )}
        </div>
      </div>

      {/* Bottom Comment Form */}
      <form
        className="shrink-0 border-t border-line-soft bg-page/70 p-2.5"
        onSubmit={(e) => {
          e.preventDefault()
          void handleSubmitComment()
        }}
      >
        {replyTarget && (
          <div className="mb-1.5 flex items-center justify-between gap-2 rounded-[6px] bg-inset px-2 py-1 text-[11px] text-ink-2">
            <span className="truncate">
              {t('group.taskReplyingTo', {
                author: formatCommentAuthorDisplay(replyTarget.author_display, t),
              })}
            </span>
            <button
              type="button"
              onClick={() => setReplyToId(null)}
              className="cursor-pointer text-ink-3 hover:text-ink"
            >
              <X className="size-3" />
            </button>
          </div>
        )}
        <div className="flex items-center gap-1.5">
          <div className="relative flex-1">
            <Input
              ref={commentInputRef}
              data-task-comment-input
              value={commentBody}
              onChange={(e) => setCommentBody(e.target.value)}
              placeholder={t('group.commentPlaceholder')}
              className="h-7 flex-1 pr-8 text-[12px]"
            />
            <VoiceDictationControl
              id={`group-task-comment-${task.task_id}`}
              variant="compact-inline"
              value={commentBody}
              onChange={setCommentBody}
              inputRef={commentInputRef}
            />
          </div>
          <Button
            size="xs"
            variant="ink"
            type="submit"
            loading={submittingComment}
            disabled={!commentBody.trim()}
            data-task-comment-submit
          >
            {t('common.send')}
          </Button>
        </div>
      </form>
    </div>
  )
}
