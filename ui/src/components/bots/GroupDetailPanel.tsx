// Group Detail Panel: Members Editor, Routing Policy (`SelectableOptionCard` + `StyledSelect` lead bot),
// D47-4 Member Routes (`RouteTargetCascader`) + "+ Create Bot & Add to Group" Dialog, Shared Memory.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Bot, BotId, FallbackSlot, Group, GroupPolicy, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { resolveEffectiveBotRoute, setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Avatar } from '@/components/ui/avatar'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Field } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { GroupMembersEditorCard } from '@/components/views/GroupMembersEditorCard'
import { CreateBotForGroupDialog } from './CreateBotForGroupDialog'
import { MemoryListPanel } from './MemoryListPanel'

export function GroupDetailPanel({
  group,
  bots,
  activeWorkspaceScope,
  onEditAvatar,
}: {
  group: Group
  bots: Bot[]
  activeWorkspaceScope: WorkspaceScope | null
  onEditAvatar: () => void
}) {
  const { t } = useTranslation()
  const memories = useAppStore((s) => s.memories)
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const saveGroup = useAppStore((s) => s.saveGroup)
  const saveFallbackChain = useAppStore((s) => s.saveFallbackChain)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const [createBotOpen, setCreateBotOpen] = useState(false)

  const memberBots = useMemo(
    () =>
      group.member_bot_ids
        .map((id) => bots.find((b) => b.bot_id === id))
        .filter((b): b is Bot => Boolean(b)),
    [group.member_bot_ids, bots],
  )

  const handleMemberRouteChange = async (
    member: Bot,
    next: { backendId: string; modelId: string; effort: string | null },
  ) => {
    setBotReasoningPref(member.bot_id, next)
    const chain = fallbackChains.find((c) => c.chain_id === member.fallback_chain_id)
    if (!chain) return
    const nextSlot0: FallbackSlot = chain.slots[0]
      ? { ...chain.slots[0], backend_id: next.backendId, model_id: next.modelId, effort: next.effort }
      : {
          backend_id: next.backendId,
          model_id: next.modelId,
          effort: next.effort,
          permission_profile: 'standard_workspace',
          health: { kind: 'ready' },
        }
    await saveFallbackChain(chain.chain_id, chain.name, chain.shared, [nextSlot0, ...chain.slots.slice(1)])
  }

  const groupMemories = useMemo(
    () => memories.filter((m) => m.scope.kind === 'group_convention' && m.scope.group_id === group.group_id),
    [memories, group.group_id],
  )

  const updateGroupPolicy = async (policy: GroupPolicy) => {
    await saveGroup(group.group_id, group.display_name, group.member_bot_ids, policy)
  }

  const toggleGroupMember = async (botId: BotId) => {
    const has = group.member_bot_ids.includes(botId)
    const nextMembers = has
      ? group.member_bot_ids.filter((id) => id !== botId)
      : [...group.member_bot_ids, botId]
    if (nextMembers.length === 0) return
    await saveGroup(group.group_id, group.display_name, nextMembers, group.policy)
  }

  return (
    <div className="mx-auto flex max-w-[760px] flex-col gap-5" data-slot="group-detail">
      <GroupMembersEditorCard
        group={group}
        bots={bots}
        onEditAvatar={onEditAvatar}
        onUpdateMembers={async (nextMembers) => {
          await saveGroup(group.group_id, group.display_name, nextMembers, group.policy)
        }}
        onQuickCreateBot={() => setCreateBotOpen(true)}
      />

      <Card>
        <CardHeader className="flex flex-row items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <Icon name="users" size={18} className="text-ink-2" />
            <CardTitle>{group.display_name}</CardTitle>
          </div>
          <Button
            size="sm"
            variant="primary"
            onClick={() =>
              void createNewSession(
                { kind: 'group_chat', group_id: group.group_id },
                activeWorkspaceScope ?? { kind: 'unbound' },
                group.display_name,
              )
            }
          >
            <Icon name="message" size={13} />
            {t('bots.groupStartChat')}
          </Button>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <div>
            <div className="mb-2 text-[12.5px] font-medium text-ink">{t('bots.groupMembersTitle')}</div>
            <div className="flex flex-wrap gap-2">
              {bots.map((b) => {
                const active = group.member_bot_ids.includes(b.bot_id)
                return (
                  <Button
                    key={b.bot_id}
                    size="xs"
                    variant={active ? 'primary' : 'default'}
                    onClick={() => void toggleGroupMember(b.bot_id)}
                  >
                    <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                    <span>{b.display_name}</span>
                    {active && <Icon name="check" size={11} />}
                  </Button>
                )
              })}
            </div>
          </div>

          {memberBots.length > 0 && (
            <div className="flex flex-col gap-2" data-slot="group-member-routes">
              <div className="text-[12.5px] font-medium text-ink">{t('bots.groupMemberRoutesTitle')}</div>
              <div className="flex flex-col gap-1.5">
                {memberBots.map((member) => {
                  const route = resolveEffectiveBotRoute(member, fallbackChains, backends)
                  return (
                    <div
                      key={member.bot_id}
                      data-group-member-route-row={member.bot_id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 ring-1 ring-line-soft"
                    >
                      <div className="flex min-w-[120px] items-center gap-2">
                        <Avatar agentId={member.bot_id} name={member.display_name} size={20} />
                        <span className="truncate text-[12px] font-medium text-ink" title={member.display_name}>
                          {member.display_name}
                        </span>
                      </div>
                      <div className="min-w-[230px] flex-1 max-w-[360px]">
                        <RouteTargetCascader
                          variant="field"
                          backends={backends}
                          backendId={route.backendId}
                          modelId={route.modelId}
                          effort={route.effort}
                          ariaLabel={`${member.display_name} · ${t('bots.primaryRouteLabel')}`}
                          triggerDataAttrs={{ 'data-group-member-route': member.bot_id }}
                          onChange={(next) => void handleMemberRouteChange(member, next)}
                        />
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>
          )}

          <div>
            <div className="mb-2 flex items-center justify-between">
              <span className="text-[12.5px] font-medium text-ink">{t('bots.groupPolicyTitle')}</span>
              <span className="font-mono text-[11.5px] text-ink-3">
                {t('bots.groupMaxHops', { count: group.policy.max_bot_hops })}
              </span>
            </div>

            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              {(
                [
                  {
                    kind: 'smart_route' as const,
                    title: t('bots.groupRoutingSmart'),
                    desc: t('bots.groupRoutingSmartDesc'),
                  },
                  {
                    kind: 'mention_only' as const,
                    title: t('bots.groupRoutingMention'),
                    desc: t('bots.groupRoutingMentionDesc'),
                  },
                  {
                    kind: 'lead_bot' as const,
                    title: t('bots.groupRoutingLead'),
                    desc: t('bots.groupRoutingLeadDesc'),
                  },
                ] as const
              ).map((opt) => {
                const selected = group.policy.routing_mode.kind === opt.kind
                return (
                  <SelectableOptionCard
                    key={opt.kind}
                    selected={selected}
                    data-routing-mode={opt.kind}
                    title={opt.title}
                    description={opt.desc}
                    onClick={() => {
                      const routing_mode =
                        opt.kind === 'smart_route'
                          ? ({ kind: 'smart_route', max_active_bots: 2 } as const)
                          : opt.kind === 'mention_only'
                            ? ({ kind: 'mention_only' } as const)
                            : ({
                                kind: 'lead_bot',
                                lead_bot_id: group.member_bot_ids[0] ?? bots[0]?.bot_id ?? 'bot-architect',
                              } as const)
                      void updateGroupPolicy({ ...group.policy, routing_mode })
                    }}
                  />
                )
              })}
            </div>

            {group.policy.routing_mode.kind === 'lead_bot' && (
              <div className="mt-3 max-w-xs">
                <Field label={t('bots.groupLeadBotLabel')}>
                  <StyledSelect
                    aria-label={t('bots.groupLeadBotLabel')}
                    size="sm"
                    value={group.policy.routing_mode.lead_bot_id}
                    onValueChange={(leadId) =>
                      void updateGroupPolicy({
                        ...group.policy,
                        routing_mode: { kind: 'lead_bot', lead_bot_id: leadId },
                      })
                    }
                    options={bots
                      .filter((b) => group.member_bot_ids.includes(b.bot_id))
                      .map((b) => ({ value: b.bot_id, label: b.display_name }))}
                  />
                </Field>
              </div>
            )}
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>{t('bots.groupSharedMemoryTitle')}</CardTitle>
        </CardHeader>
        <CardContent>
          <MemoryListPanel
            entries={groupMemories}
            scope={{ kind: 'group_convention', group_id: group.group_id }}
          />
        </CardContent>
      </Card>
      <CreateBotForGroupDialog open={createBotOpen} group={group} onOpenChange={setCreateBotOpen} />
    </div>
  )
}
