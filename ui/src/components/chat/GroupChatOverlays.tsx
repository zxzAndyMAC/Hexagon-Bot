// D31 + D39-3 Multi-Bot Group Chat Header Controls:
// 1. GroupMembersPopover: compact member roster with 6-state avatars + inline Group Name edit.
// 2. GroupTasksDrawer trigger wired to authoritative persistent groupTasksSlice (single source of truth).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CheckSquare, Pencil, Users, X } from 'lucide-react'
import type { Group, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'
import { GroupTasksDrawer } from './GroupTasksDrawer'

export function GroupChatHeaderControls({ group, sessionId }: { group: Group; sessionId: SessionId }) {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const avatarHashes = useMemo(() => bots.map((b) => b.avatar?.hash), [bots])
  const resolveAvatar = useAvatarResolver(avatarHashes)
  const taskTotalCount = useAppStore((s) => s.groupTaskMetaByGroup[group.group_id]?.totalCount ?? 0)
  const renameGroup = useAppStore((s) => s.renameGroup)
  const listGroupTasks = useAppStore((s) => s.listGroupTasks)
  const subscribeGroupTasks = useAppStore((s) => s.subscribeGroupTasks)
  const unsubscribeGroupTasks = useAppStore((s) => s.unsubscribeGroupTasks)

  const [membersOpen, setMembersOpen] = useState(false)
  const [tasksOpen, setTasksOpen] = useState(false)
  const [renaming, setRenaming] = useState(false)
  const [nameDraft, setNameDraft] = useState(group.display_name)
  const containerRef = useRef<HTMLDivElement | null>(null)

  const leadBotId = group.policy.routing_mode.kind === 'lead_bot' ? group.policy.routing_mode.lead_bot_id : null

  // V42-P0-1 (INV-V42-03): Keep group task count & stream subscribed even while drawer is closed
  // so header task badge updates immediately (0 -> N) when the coordinator creates/delegates tasks.
  useEffect(() => {
    void listGroupTasks(group.group_id, { sessionId, includeClosed: false })
  }, [group.group_id, sessionId, listGroupTasks])

  useEffect(() => {
    if (tasksOpen) return
    void subscribeGroupTasks(group.group_id)
    return () => {
      void unsubscribeGroupTasks()
    }
  }, [group.group_id, tasksOpen, subscribeGroupTasks, unsubscribeGroupTasks])

  useEffect(() => {
    if (!membersOpen) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMembersOpen(false)
    }
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null
      if (target && containerRef.current?.contains(target)) return
      setMembersOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onPointerDown)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onPointerDown)
    }
  }, [membersOpen])

  const memberBots = group.member_bot_ids
    .map((id) => bots.find((b) => b.bot_id === id))
    .filter((b): b is NonNullable<typeof b> => Boolean(b))

  const saveRename = async () => {
    const trimmed = nameDraft.trim()
    if (trimmed && trimmed !== group.display_name) {
      await renameGroup(group.group_id, trimmed)
    }
    setRenaming(false)
  }

  return (
    <div ref={containerRef} className="relative flex shrink-0 items-center gap-1.5">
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
          className="hidden h-6 cursor-pointer items-center gap-1 rounded-[6px] px-1.5 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink @[600px]:inline-flex"
        >
          <Pencil className="size-3" />
        </button>
      )}

      {/* Group Members Trigger with Stacked Member Avatars */}
      <button
        type="button"
        data-group-members-trigger
        aria-label={`${group.display_name} (${memberBots.length})`}
        title={`${group.display_name} (${memberBots.length})`}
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
          <>
            <Users className="size-3.5 shrink-0 @[580px]:hidden" aria-hidden="true" />
            <span className="hidden items-center -space-x-1.5 @[580px]:flex" aria-hidden="true">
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
          </>
        ) : (
          <Users className="size-3.5" aria-hidden="true" />
        )}
        <span className="font-mono tabular-nums">{memberBots.length}</span>
      </button>

      {/* Authoritative Persistent Group Tasks Board Trigger */}
      <button
        type="button"
        data-group-tasks-trigger
        aria-label={t('group.tasksTitle')}
        title={t('group.tasksTitle')}
        onClick={() => {
          setMembersOpen(false)
          setTasksOpen((v) => !v)
        }}
        className={[
          'inline-flex h-7 shrink-0 cursor-pointer items-center gap-1.5 rounded-[7px] px-2 text-[11.5px] ring-1 ring-line transition-colors',
          tasksOpen ? 'bg-hover-2 text-ink' : 'bg-inset text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <CheckSquare className="size-3.5 shrink-0" />
        <span className="hidden @[920px]:inline">{t('group.tasksTitle')}</span>
        {taskTotalCount > 0 && (
          <span data-group-tasks-badge className="font-mono text-[10.5px] text-ink-3 tabular-nums">
            {taskTotalCount}
          </span>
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
                <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-ink">
                  {stripLeadingEmoji(bot.display_name)}
                </span>
                {leadBotId === bot.bot_id && (
                  <Badge variant="info" data-group-coordinator-badge={bot.bot_id} className="shrink-0">
                    {t('group.coordinatorBadge')}
                  </Badge>
                )}
              </div>
            ))}
          </div>
        </div>
      )}

      <GroupTasksDrawer
        open={tasksOpen}
        group={group}
        sessionId={sessionId}
        memberBots={memberBots}
        onClose={() => setTasksOpen(false)}
      />
    </div>
  )
}
