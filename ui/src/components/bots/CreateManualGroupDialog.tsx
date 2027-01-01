// V414 §1 Manual Group Draft Dialog: zero silent persistence, zero pre-selected members,
// safest default MentionOnly policy, and LeadBot strictly restricted to selected members.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Search, Users, X } from 'lucide-react'
import type { BotId, GroupPolicy } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Field, Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

type RoutingKind = 'mention_only' | 'smart_route' | 'lead_bot'

export function CreateManualGroupDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const createManualGroup = useAppStore((s) => s.createManualGroup)
  const resolveAvatar = useAvatarResolver(useMemo(() => bots.map((b) => b.avatar?.hash), [bots]))

  const [name, setName] = useState('')
  const [search, setSearch] = useState('')
  const [selectedMemberIds, setSelectedMemberIds] = useState<BotId[]>([])
  const [routingKind, setRoutingKind] = useState<RoutingKind>('mention_only')
  const [leadBotId, setLeadBotId] = useState<BotId | null>(null)
  const [submitting, setSubmitting] = useState(false)
  const [prevOpen, setPrevOpen] = useState(open)

  if (open !== prevOpen) {
    setPrevOpen(open)
    setName('')
    setSearch('')
    setSelectedMemberIds([])
    setRoutingKind('mention_only')
    setLeadBotId(null)
    setSubmitting(false)
  }

  const filteredBots = useMemo(() => {
    const q = search.trim().toLowerCase()
    return q ? bots.filter((b) => b.display_name.toLowerCase().includes(q)) : bots
  }, [bots, search])

  const selectedSet = useMemo(() => new Set(selectedMemberIds), [selectedMemberIds])
  const selectedBots = useMemo(() => bots.filter((b) => selectedSet.has(b.bot_id)), [bots, selectedSet])
  const effectiveLeadBotId = leadBotId && selectedSet.has(leadBotId) ? leadBotId : null

  const toggleMember = (botId: BotId) => {
    setSelectedMemberIds((prev) => {
      if (prev.includes(botId)) {
        if (leadBotId === botId) setLeadBotId(null)
        return prev.filter((id) => id !== botId)
      }
      return [...prev, botId]
    })
  }

  const canConfirm = !submitting && selectedMemberIds.length > 0 && (routingKind !== 'lead_bot' || effectiveLeadBotId !== null)
  const handleClose = (next: boolean) => { if (next || !submitting) onOpenChange(next) }

  const handleConfirm = async () => {
    if (!canConfirm) return
    const policy: GroupPolicy = {
      routing_mode:
        routingKind === 'smart_route'
          ? { kind: 'smart_route', max_active_bots: Math.min(2, Math.max(1, selectedMemberIds.length)) }
          : routingKind === 'lead_bot' && effectiveLeadBotId
            ? { kind: 'lead_bot', lead_bot_id: effectiveLeadBotId }
            : { kind: 'mention_only' },
      max_bot_hops: 3,
    }
    setSubmitting(true)
    try {
      const created = await createManualGroup({ displayName: name.trim() || t('bots.newGroup'), memberBotIds: selectedMemberIds, policy })
      if (created) onOpenChange(false)
    } finally {
      setSubmitting(false)
    }
  }

  const routingOptions = [
    { kind: 'mention_only' as const, title: t('bots.groupRoutingMention'), desc: t('bots.groupRoutingMentionDesc') },
    { kind: 'smart_route' as const, title: t('bots.groupRoutingSmart'), desc: t('bots.groupRoutingSmartDesc') },
    { kind: 'lead_bot' as const, title: t('bots.groupRoutingLead'), desc: t('bots.groupRoutingLeadDesc') },
  ]

  return (
    <Dialog open={open} onOpenChange={handleClose}>
      <DialogContent busy={submitting} data-slot="create-manual-group-dialog" className="w-[min(560px,calc(100vw-32px))] max-h-[85vh] overflow-y-auto">
        <DialogHeader>
          <DialogIcon tone="mute"><Users className="size-4" /></DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('bots.createManualGroupTitle')}</DialogTitle>
            <DialogDescription>{t('bots.createManualGroupDesc')}</DialogDescription>
          </div>
          <IconButton label={t('common.close')} size="sm" onClick={() => handleClose(false)}>
            <X className="size-3.5" />
          </IconButton>
        </DialogHeader>

        <div className="flex flex-col gap-3.5">
          <Field label={t('bots.composeGroupName')}>
            <Input value={name} onChange={(e) => setName(e.target.value)} placeholder={t('bots.createManualGroupNamePlaceholder')} data-manual-group-name />
          </Field>

          <Field label={t('bots.createManualGroupMembersLabel', { count: selectedMemberIds.length })}>
            {bots.length === 0 ? (
              <div data-manual-group-empty-bots className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
                {t('bots.createManualGroupNoBots')}
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                <Input
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={t('bots.createManualGroupSearchPlaceholder')}
                  leading={<Search className="size-3.5 text-ink-3" />}
                  data-manual-group-search
                />
                <div className="flex max-h-48 flex-col gap-1 overflow-y-auto rounded-[var(--r-sm)] bg-inset p-1.5 ring-1 ring-line-soft">
                  {filteredBots.length === 0 ? (
                    <div className="px-2 py-3 text-center text-[12px] text-ink-3">{t('bots.createManualGroupNoMatches')}</div>
                  ) : (
                    filteredBots.map((bot) => {
                      const checked = selectedSet.has(bot.bot_id)
                      const route = resolveEffectiveBotRoute(bot, fallbackChains, backends)
                      const backendName = backends.find((b) => b.backend_id === route.backendId)?.display_name ?? route.backendId
                      return (
                        <button
                          key={bot.bot_id}
                          type="button"
                          role="checkbox"
                          aria-checked={checked}
                          data-manual-group-member={bot.bot_id}
                          onClick={() => toggleMember(bot.bot_id)}
                          className={['hx-focus flex w-full cursor-pointer items-center gap-2.5 rounded-[var(--r-xs)] px-2 py-1.5 text-left transition-colors', checked ? 'bg-surface ring-1 ring-accent-edge' : 'hover:bg-hover'].join(' ')}
                        >
                          <span aria-hidden="true" className={['grid size-4 shrink-0 place-items-center rounded-[var(--r-xs)] ring-1', checked ? 'bg-accent text-accent-ink ring-accent' : 'bg-surface ring-line'].join(' ')}>
                            {checked && <Check className="size-3" />}
                          </span>
                          <BotAvatarWithPresence id={bot.bot_id} name={bot.display_name} colorToken={bot.color_token} customAvatar={resolveAvatar('bot', bot.bot_id, bot.avatar?.hash)} variant="menu" cutoutBg={checked ? 'surface' : 'inset'} />
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-[12.5px] font-medium text-ink">{stripLeadingEmoji(bot.display_name)}</div>
                            <div className="truncate font-mono text-[11px] text-ink-3">{backendName} · {route.modelId}</div>
                          </div>
                          <Badge variant="neutral">
                            {bot.tool_permissions.kind === 'read_only' ? t('bots.permReadOnlyBadge') : t('bots.permStandardBadge')}
                          </Badge>
                        </button>
                      )
                    })
                  )}
                </div>
              </div>
            )}
          </Field>

          <Field label={t('bots.groupPolicyTitle')}>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              {routingOptions.map((opt) => (
                <SelectableOptionCard key={opt.kind} selected={routingKind === opt.kind} data-manual-group-routing={opt.kind} title={opt.title} description={opt.desc} onClick={() => setRoutingKind(opt.kind)} />
              ))}
            </div>
          </Field>

          {routingKind === 'lead_bot' && (
            <Field label={t('bots.groupLeadBotLabel')}>
              <StyledSelect
                aria-label={t('bots.groupLeadBotLabel')}
                size="sm"
                data-manual-group-lead-select
                value={effectiveLeadBotId ?? ''}
                placeholder={t('bots.createManualGroupLeadPlaceholder')}
                disabled={selectedBots.length === 0}
                onValueChange={(val) => setLeadBotId(val || null)}
                options={selectedBots.map((b) => ({ value: b.bot_id, label: stripLeadingEmoji(b.display_name) }))}
              />
            </Field>
          )}
        </div>

        <DialogFooter>
          <Button variant="ghost" size="sm" data-manual-group-cancel onClick={() => handleClose(false)}>{t('common.cancel')}</Button>
          <Button variant="primary" size="sm" data-manual-group-confirm loading={submitting} disabled={!canConfirm} onClick={() => void handleConfirm()}>
            {t('bots.createManualGroupConfirm')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
