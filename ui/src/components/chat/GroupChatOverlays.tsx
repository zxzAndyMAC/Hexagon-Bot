// D31 + D39-3 Non-Persistent Multi-Bot Group Chat Overlays:
// 1. GroupMembersPopover: compact member roster with 6-state avatars + inline Group Name edit.
// 2. GroupTasksDrawer: Multi-column task board combining authoritative daemon NeedsYou + active sessions
//    with clearly source-labeled local lightweight tasks & comments.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, CheckSquare, Pencil, Plus, Users, X } from 'lucide-react'
import type { Group, SessionId } from '@hexagon/protocol-ts'
import { useAppStore, type LocalGroupTask } from '@/store'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'

export function GroupChatHeaderControls({ group, sessionId }: { group: Group; sessionId: SessionId }) {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const avatarHashes = useMemo(() => bots.map((b) => b.avatar?.hash), [bots])
  const resolveAvatar = useAvatarResolver(avatarHashes)
  const needsYouEntries = useAppStore((s) => s.needsYouEntries)
  const localGroupTasks = useAppStore((s) => s.localGroupTasks)
  const renameGroup = useAppStore((s) => s.renameGroup)
  const addLocalGroupTask = useAppStore((s) => s.addLocalGroupTask)
  const updateLocalGroupTaskStatus = useAppStore((s) => s.updateLocalGroupTaskStatus)
  const addLocalGroupTaskComment = useAppStore((s) => s.addLocalGroupTaskComment)
  const setActiveView = useAppStore((s) => s.setActiveView)

  const [membersOpen, setMembersOpen] = useState(false)
  const [tasksOpen, setTasksOpen] = useState(false)
  const [renaming, setRenaming] = useState(false)
  const [nameDraft, setNameDraft] = useState(group.display_name)
  const [newTaskTitle, setNewTaskTitle] = useState('')
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null)
  const [commentDraft, setCommentDraft] = useState('')
  const containerRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!membersOpen && !tasksOpen) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setMembersOpen(false)
        setTasksOpen(false)
      }
    }
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null
      if (target && containerRef.current?.contains(target)) return
      setMembersOpen(false)
      setTasksOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
    }
  }, [membersOpen, tasksOpen])

  const memberBots = group.member_bot_ids
    .map((id) => bots.find((b) => b.bot_id === id))
    .filter((b): b is NonNullable<typeof b> => Boolean(b))

  const sessionLocalTasks = localGroupTasks.filter((tk) => tk.sessionId === sessionId)
  const totalTaskCount = needsYouEntries.length + sessionLocalTasks.length
  const selectedTask = sessionLocalTasks.find((tk) => tk.id === selectedTaskId) ?? null

  const saveRename = async () => {
    const trimmed = nameDraft.trim()
    if (trimmed && trimmed !== group.display_name) {
      await renameGroup(group.group_id, trimmed)
    }
    setRenaming(false)
  }

  return (
    <div ref={containerRef} className="relative flex items-center gap-1.5">
      {/* Inline Group Name Edit Trigger (D39-3) */}
      {renaming ? (
        <form
          onSubmit={(e) => {
            e.preventDefault()
            void saveRename()
          }}
          className="flex items-center gap-1"
        >
          <Input
            autoFocus
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            onBlur={() => void saveRename()}
            onKeyDown={(e) => {
              if (e.key === 'Escape') setRenaming(false)
            }}
            data-group-inline-rename
            className="h-6 w-36 text-[12px]"
          />
        </form>
      ) : (
        <button
          type="button"
          data-group-rename-btn
          title={t('group.renameTooltip')}
          onClick={() => {
            setNameDraft(group.display_name)
            setRenaming(true)
          }}
          className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-[6px] px-1.5 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink"
        >
          <Pencil className="size-3" />
        </button>
      )}

      {/* Group Members Trigger with Stacked Member Avatars */}
      <button
        type="button"
        data-group-members-trigger
        onClick={() => {
          setTasksOpen(false)
          setMembersOpen((v) => !v)
        }}
        className={[
          'inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-full px-2 text-[11.5px] ring-1 ring-line transition-colors',
          membersOpen ? 'bg-hover-2 text-ink' : 'bg-inset text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        {memberBots.length > 0 ? (
          <span className="flex items-center -space-x-1.5" aria-hidden="true">
            {memberBots.slice(0, 3).map((m) => (
              <BotAvatarWithPresence
                key={m.bot_id}
                id={m.bot_id}
                name={m.display_name}
                colorToken={m.color_token}
                customAvatar={resolveAvatar('bot', m.bot_id, m.avatar?.hash)}
                variant="chip"
                cutoutBg="page"
              />
            ))}
          </span>
        ) : (
          <Users className="size-3.5" />
        )}
        <span className="font-mono tabular-nums">{memberBots.length}</span>
      </button>

      {/* Group Tasks Board Trigger */}
      <button
        type="button"
        data-group-tasks-trigger
        onClick={() => {
          setMembersOpen(false)
          setTasksOpen((v) => !v)
        }}
        className={[
          'inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-[7px] px-2 text-[11.5px] ring-1 ring-line transition-colors',
          tasksOpen ? 'bg-hover-2 text-ink' : 'bg-inset text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <CheckSquare className="size-3.5" />
        <span>{t('group.tasksTitle')}</span>
        {totalTaskCount > 0 && (
          <span className="font-mono text-[10.5px] tabular-nums text-ink-3">{totalTaskCount}</span>
        )}
      </button>

      {/* Members Popover */}
      {membersOpen && (
        <div
          role="dialog"
          data-slot="group-members-popover"
          className="hx-reveal absolute top-[calc(100%+6px)] right-0 z-50 w-[260px] rounded-[var(--r-panel)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="text-[12px] font-semibold text-ink">
              {group.display_name} ({memberBots.length})
            </span>
            <button
              type="button"
              aria-label={t('common.close')}
              onClick={() => setMembersOpen(false)}
              className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
            >
              <X className="size-3.5" />
            </button>
          </div>
          <div className="flex flex-col gap-1.5">
            {memberBots.map((bot) => (
              <div key={bot.bot_id} className="flex items-center gap-2 rounded-[var(--r-sm)] bg-inset px-2 py-1.5">
                <BotAvatarWithPresence
                  id={bot.bot_id}
                  name={bot.display_name}
                  colorToken={bot.color_token}
                  customAvatar={resolveAvatar('bot', bot.bot_id, bot.avatar?.hash)}
                  variant="list"
                  cutoutBg="inset"
                />
                <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-ink">{bot.display_name}</span>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Non-Persistent Multi-Column Group Task Board Drawer */}
      {tasksOpen && (
        <div
          role="dialog"
          data-slot="group-tasks-drawer"
          className="hx-reveal fixed top-12 right-4 bottom-4 z-50 flex w-[360px] max-w-[calc(100vw-32px)] flex-col overflow-hidden rounded-[var(--r-panel)] bg-surface shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <div className="flex items-center justify-between border-b border-line-soft px-3.5 py-2.5">
            <span className="text-[13px] font-semibold text-ink">{t('group.tasksTitle')}</span>
            <button
              type="button"
              aria-label={t('common.close')}
              onClick={() => setTasksOpen(false)}
              className="cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
            >
              <X className="size-3.5" />
            </button>
          </div>

          <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
            {/* Daemon Authoritative NeedsYou Section */}
            <div>
              <div className="mb-1.5 flex items-center justify-between text-[11px] font-semibold text-ink-3">
                <span>{t('group.daemonTasksLabel')}</span>
                <span className="font-mono">{needsYouEntries.length}</span>
              </div>
              {needsYouEntries.length === 0 ? (
                <div className="rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
                  {t('needsYou.emptyTitle')}
                </div>
              ) : (
                <div className="flex flex-col gap-1.5">
                  {needsYouEntries.map((entry) => (
                    <button
                      key={entry.item_id}
                      type="button"
                      onClick={() => {
                        setTasksOpen(false)
                        setActiveView('needs-you')
                      }}
                      className="flex w-full cursor-pointer flex-col gap-1 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset p-2.5 text-left ring-1 ring-line-soft hover:bg-hover"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-[12px] font-medium text-ink">{entry.title}</span>
                        <Badge variant="neutral">{t('group.sourceDaemon')}</Badge>
                      </div>
                      <span className="line-clamp-2 text-[11px] text-ink-3">{entry.summary}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>

            {/* Local Lightweight Group Todos (clearly labeled as local!) */}
            <div className="border-t border-line-soft pt-3">
              <div className="mb-1.5 flex items-center justify-between text-[11px] font-semibold text-ink-3">
                <span>{t('group.localTasksLabel')}</span>
                <span className="font-mono">{sessionLocalTasks.length}</span>
              </div>

              <form
                className="mb-2 flex gap-1.5"
                onSubmit={(e) => {
                  e.preventDefault()
                  if (!newTaskTitle.trim()) return
                  addLocalGroupTask(sessionId, newTaskTitle, '', memberBots[0]?.bot_id)
                  setNewTaskTitle('')
                }}
              >
                <Input
                  value={newTaskTitle}
                  onChange={(e) => setNewTaskTitle(e.target.value)}
                  placeholder={t('group.addLocalTaskPlaceholder')}
                  className="h-7 flex-1 text-[12px]"
                />
                <Button size="xs" variant="default" type="submit" disabled={!newTaskTitle.trim()}>
                  <Plus className="size-3" />
                </Button>
              </form>

              <div className="flex flex-col gap-1.5">
                {sessionLocalTasks.map((tk) => (
                  <div
                    key={tk.id}
                    className="rounded-[var(--r-sm)] bg-inset p-2.5 ring-1 ring-line-soft"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <button
                        type="button"
                        onClick={() => setSelectedTaskId(selectedTaskId === tk.id ? null : tk.id)}
                        className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                      >
                        <span
                          className={[
                            'size-1.5 shrink-0 rounded-full',
                            tk.status === 'in_progress'
                              ? 'bg-accent-strong'
                              : tk.status === 'waiting'
                                ? 'bg-orange'
                                : tk.status === 'closed'
                                  ? 'bg-ink-3'
                                  : 'ring-1 ring-ink-3',
                          ].join(' ')}
                        />
                        <span className="truncate text-[12px] font-medium text-ink">{tk.title}</span>
                      </button>
                      <Badge variant="line">{t('group.sourceLocal')}</Badge>
                    </div>
                    <div className="mt-2 flex flex-wrap gap-1">
                      {(['in_progress', 'waiting', 'planned', 'closed'] as LocalGroupTask['status'][]).map((st) => (
                        <button
                          key={st}
                          type="button"
                          onClick={() => updateLocalGroupTaskStatus(tk.id, st)}
                          className={[
                            'inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[10px]',
                            tk.status === st ? 'bg-hover-2 font-semibold text-ink' : 'text-ink-3 hover:bg-hover',
                          ].join(' ')}
                        >
                          {tk.status === st && <Check className="size-2.5" />}
                          {t(`group.taskStatus.${st}`)}
                        </button>
                      ))}
                    </div>

                    {selectedTask?.id === tk.id && (
                      <div className="mt-2 border-t border-line-soft pt-2">
                        {tk.comments.map((c) => (
                          <div key={c.id} className="mb-1 text-[11px] text-ink-2">
                            <span className="font-medium text-ink">{c.author}: </span>
                            {c.text}
                          </div>
                        ))}
                        <form
                          className="mt-1.5 flex gap-1"
                          onSubmit={(e) => {
                            e.preventDefault()
                            if (!commentDraft.trim()) return
                            addLocalGroupTaskComment(tk.id, t('common.you'), commentDraft)
                            setCommentDraft('')
                          }}
                        >
                          <Input
                            value={commentDraft}
                            onChange={(e) => setCommentDraft(e.target.value)}
                            placeholder={t('group.commentPlaceholder')}
                            className="h-6 flex-1 text-[11px]"
                          />
                          <Button size="xs" variant="default" type="submit">
                            {t('common.send')}
                          </Button>
                        </form>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
