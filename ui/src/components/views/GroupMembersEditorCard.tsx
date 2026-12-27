// D29-4 & D39-3 Group Inline Rename + Full Member Editor + 2x2 Mosaic Avatar Setup Trigger.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Pencil, Plus, Search, UserMinus, UserPlus, X } from 'lucide-react'
import type { Bot, BotId, Group } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'

export function GroupMembersEditorCard({
  group,
  bots,
  onEditAvatar,
  onUpdateMembers,
  onQuickCreateBot,
}: {
  group: Group
  bots: Bot[]
  onEditAvatar: () => void
  onUpdateMembers: (memberBotIds: BotId[]) => Promise<void>
  onQuickCreateBot: () => void
}) {
  const { t } = useTranslation()
  const avatarHashes = useMemo(
    () => [group.avatar?.hash, ...bots.map((b) => b.avatar?.hash)],
    [group.avatar?.hash, bots],
  )
  const resolveAvatar = useAvatarResolver(avatarHashes)
  const renameGroup = useAppStore((s) => s.renameGroup)

  const [renaming, setRenaming] = useState(false)
  const [nameDraft, setNameDraft] = useState(group.display_name)
  const [memberSearch, setMemberSearch] = useState('')
  const [busy, setBusy] = useState(false)

  const memberBots = useMemo(
    () =>
      group.member_bot_ids
        .map((id) => bots.find((b) => b.bot_id === id))
        .filter((b): b is Bot => Boolean(b)),
    [group.member_bot_ids, bots],
  )

  const availableBots = useMemo(() => {
    const q = memberSearch.trim().toLowerCase()
    const inGroup = new Set(group.member_bot_ids)
    return bots.filter((b) => {
      if (inGroup.has(b.bot_id)) return false
      if (!q) return true
      return b.display_name.toLowerCase().includes(q)
    })
  }, [bots, group.member_bot_ids, memberSearch])

  const saveRename = async () => {
    const trimmed = nameDraft.trim()
    if (trimmed && trimmed !== group.display_name) {
      await renameGroup(group.group_id, trimmed)
    }
    setRenaming(false)
  }

  const handleAddMember = async (botId: BotId) => {
    if (group.member_bot_ids.includes(botId)) return
    setBusy(true)
    try {
      await onUpdateMembers([...group.member_bot_ids, botId])
    } finally {
      setBusy(false)
    }
  }

  const handleRemoveMember = async (botId: BotId) => {
    if (group.member_bot_ids.length <= 1) return
    setBusy(true)
    try {
      await onUpdateMembers(group.member_bot_ids.filter((id) => id !== botId))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div
      data-slot="group-members-editor"
      className="mb-4 flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      {/* Group Avatar (2x2 Mosaic + editable) & Inline Rename */}
      <div className="flex flex-wrap items-center gap-3">
        <GroupAvatar
          name={group.display_name}
          members={memberBots.map((m) => ({
            id: m.bot_id,
            name: m.display_name,
            colorToken: m.color_token,
            customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
          }))}
          customAvatar={resolveAvatar('group', group.group_id, group.avatar?.hash)}
          variant="detail"
          editable
          onEditAvatar={onEditAvatar}
        />

        <div className="min-w-0 flex-1">
          {renaming ? (
            <form
              onSubmit={(e) => {
                e.preventDefault()
                void saveRename()
              }}
              className="flex items-center gap-1.5"
            >
              <Input
                value={nameDraft}
                onChange={(e) => setNameDraft(e.target.value)}
                autoFocus
                data-group-detail-rename-input
                className="h-8 max-w-xs text-[14px] font-semibold"
              />
              <Button size="xs" variant="primary" type="submit" data-group-detail-rename-save>
                <Check className="size-3" />
              </Button>
              <Button size="xs" variant="ghost" type="button" onClick={() => setRenaming(false)}>
                <X className="size-3" />
              </Button>
            </form>
          ) : (
            <div className="flex items-center gap-2">
              <h2 className="truncate text-[16px] font-semibold text-ink">{group.display_name}</h2>
              <button
                type="button"
                data-group-detail-rename-btn
                onClick={() => {
                  setNameDraft(group.display_name)
                  setRenaming(true)
                }}
                className="hx-focus grid size-6 cursor-pointer place-items-center rounded text-ink-3 hover:bg-hover hover:text-ink"
                aria-label={t('group.renameAction')}
              >
                <Pencil className="size-3.5" />
              </button>
              <Badge variant="neutral" data-group-member-count>
                {t('group.memberCount', { count: memberBots.length })}
              </Badge>
            </div>
          )}
          <p className="mt-0.5 text-[12px] text-ink-3">{t('bots.groupMembersEditorHint')}</p>
        </div>

        <Button size="xs" variant="default" data-group-quick-new-bot onClick={onQuickCreateBot}>
          <Plus className="size-3" />
          {t('bots.newBotAndAdd')}
        </Button>
      </div>

      {/* Current Members */}
      <div className="flex flex-wrap gap-1.5">
        {memberBots.map((m) => (
          <div
            key={m.bot_id}
            data-group-member-pill={m.bot_id}
            className="inline-flex items-center gap-1.5 rounded-full bg-inset py-1 pr-1.5 pl-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <BotAvatarWithPresence
              id={m.bot_id}
              name={m.display_name}
              colorToken={m.color_token}
              customAvatar={resolveAvatar('bot', m.bot_id, m.avatar?.hash)}
              variant="chip"
            />
            <span>{stripLeadingEmoji(m.display_name)}</span>
            {memberBots.length > 1 && (
              <button
                type="button"
                disabled={busy}
                aria-label={t('bots.removeMemberAria', { name: m.display_name })}
                data-group-remove-member={m.bot_id}
                onClick={() => void handleRemoveMember(m.bot_id)}
                className="hx-focus grid size-4 cursor-pointer place-items-center rounded-full text-ink-3 hover:bg-hover hover:text-red-ink"
              >
                <UserMinus className="size-2.5" />
              </button>
            )}
          </div>
        ))}
      </div>

      {/* Add Existing Bots */}
      {bots.length > group.member_bot_ids.length && (
        <div className="flex flex-col gap-1.5 border-t border-line-soft pt-2.5">
          <div className="relative max-w-xs">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
            <Input
              value={memberSearch}
              onChange={(e) => setMemberSearch(e.target.value)}
              placeholder={t('bots.searchAddMemberPlaceholder')}
              aria-label={t('bots.searchAddMemberPlaceholder')}
              data-group-member-search
              className="h-7 pl-7 text-[12px]"
            />
          </div>
          <div className="flex flex-wrap gap-1.5">
            {availableBots.map((b) => (
              <button
                key={b.bot_id}
                type="button"
                disabled={busy}
                data-group-add-member={b.bot_id}
                onClick={() => void handleAddMember(b.bot_id)}
                className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-full bg-inset px-2.5 py-1 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink"
              >
                <UserPlus className="size-3 text-ink-3" />
                <span>{b.display_name}</span>
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  )
}
