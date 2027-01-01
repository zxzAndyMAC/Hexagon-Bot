// Persistent Top AI One-Sentence Describe-to-Assemble Bar (mod+G) + Editable Draft Card.
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { BotDraft, ComposeDraftKind } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage, isBareProtocolEnumMessage } from '@/lib/formatProtocolError'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { bindingFor } from '@/keymap'
import { sanitizeSlotsForWire } from '@/lib/fallbackSlotHelpers'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Avatar } from '@/components/ui/avatar'
import { Card } from '@/components/ui/card'
import { Field, Input, Textarea } from '@/components/ui/input'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'
import { CreateManualGroupDialog } from './CreateManualGroupDialog'

const MAX_COMPOSE_DRAFT_BOTS = 16
const OFFLINE_TEMPLATE_RATIONALE_RE = /^offline\s+template\s*[·•-]\s*no\s+model\s+connected\.?$/i

export function ComposeAssembleBar() {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const clientMode = useAppStore((s) => s.client.mode)
  const composeDraft = useAppStore((s) => s.composeDraft)
  const composeDraftId = useAppStore((s) => s.composeDraftId)
  const composeLoading = useAppStore((s) => s.composeLoading)
  const composeCancelling = useAppStore((s) => s.composeCancelling)
  const composeCancelled = useAppStore((s) => s.composeCancelled)
  const composeError = useAppStore((s) => s.composeError)
  const startComposeDraft = useAppStore((s) => s.startComposeDraft)
  const updateComposeDraft = useAppStore((s) => s.updateComposeDraft)
  const confirmComposeDraft = useAppStore((s) => s.confirmComposeDraft)
  const cancelComposeDraft = useAppStore((s) => s.cancelComposeDraft)
  const createManualBot = useAppStore((s) => s.createManualBot)

  const [manualGroupOpen, setManualGroupOpen] = useState(false)
  const [composePrompt, setComposePrompt] = useState('')
  const [composeMode, setComposeMode] = useState<'auto' | ComposeDraftKind>('auto')
  const [composeGroupSize, setComposeGroupSize] = useState<2 | 3>(2)
  const [selectedDraftBotIdx, setSelectedDraftBotIdx] = useState(0)
  const [syncedDraftId, setSyncedDraftId] = useState<string | undefined>(composeDraft?.draft_id)
  const [memberPermOverrides, setMemberPermOverrides] = useState<
    Record<string, 'standard_workspace' | 'read_only'>
  >({})
  const composeInputRef = useRef<HTMLInputElement>(null)
  const draftSoulRef = useRef<HTMLTextAreaElement>(null)

  if (composeDraft?.draft_id !== syncedDraftId) {
    setSyncedDraftId(composeDraft?.draft_id)
    setSelectedDraftBotIdx(0)
    setMemberPermOverrides({})
  }

  const effectiveMemberPerm = (tempId: string): 'standard_workspace' | 'read_only' =>
    memberPermOverrides[tempId] ?? 'standard_workspace'

  const backendDisplayName = (backendId: string) =>
    backends.find((b) => b.backend_id === backendId)?.display_name ?? backendId

  const handleComposeSubmit = () => {
    const trimmed = composePrompt.trim()
    if (!trimmed) return
    const preferredKind: ComposeDraftKind | null = composeMode === 'auto' ? null : composeMode
    const effectivePrompt =
      composeMode === 'group' && composeGroupSize === 3
        ? `${trimmed} (${t('bots.composeGroupSizePromptHint', { count: 3 })})`
        : trimmed
    void startComposeDraft(effectivePrompt, preferredKind)
  }

  const handleAddDraftMember = () => {
    if (!composeDraft || composeDraft.bots.length >= MAX_COMPOSE_DRAFT_BOTS) return
    const nextOrdinal = composeDraft.bots.length + 1
    let seq = nextOrdinal
    const existingIds = new Set(composeDraft.bots.map((b) => b.temp_id))
    while (existingIds.has(`tmp-bot-${seq}`)) seq += 1
    const tempId = `tmp-bot-${seq}`
    const defaultName = t('bots.composeDefaultMemberName', { n: nextOrdinal })
    const palette = ['c1', 'c2', 'c3', 'c4', 'c5', 'c6', 'c7', 'c8']
    const colorToken = palette[(nextOrdinal - 1) % palette.length]
    const templateSlots = (composeDraft.bots[0]?.recommended_slots ?? []).map((s) => ({ ...s }))
    const newMember: BotDraft = {
      temp_id: tempId,
      display_name: defaultName,
      color_token: colorToken,
      soul_markdown: '',
      recommended_slots: templateSlots,
      tool_permissions: { kind: 'standard_workspace' },
    }
    const nextBots = [...composeDraft.bots, newMember]
    const nextGroup = composeDraft.group
      ? { ...composeDraft.group, member_temp_ids: nextBots.map((b) => b.temp_id) }
      : nextBots.length >= 2
        ? {
            display_name: composeDraft.bots[0]?.display_name || t('bots.newGroup'),
            color_token: 'c6',
            policy: {
              routing_mode: { kind: 'smart_route' as const, max_active_bots: 2 },
              max_bot_hops: 3,
            },
            member_temp_ids: nextBots.map((b) => b.temp_id),
          }
        : null
    updateComposeDraft({
      ...composeDraft,
      kind: nextGroup ? 'group' : composeDraft.kind,
      bots: nextBots,
      group: nextGroup,
    })
    setSelectedDraftBotIdx(nextBots.length - 1)
  }

  const handleRemoveDraftMember = (removeIdx: number) => {
    if (!composeDraft || composeDraft.bots.length <= 1) return
    const removed = composeDraft.bots[removeIdx]
    const nextBots = composeDraft.bots.filter((_, i) => i !== removeIdx)
    let nextGroup = composeDraft.group
    if (nextGroup) {
      const nextMemberIds = nextBots.map((b) => b.temp_id)
      const nextRouting =
        nextGroup.policy.routing_mode.kind === 'lead_bot' &&
        nextGroup.policy.routing_mode.lead_bot_id === removed?.temp_id
          ? { kind: 'lead_bot' as const, lead_bot_id: nextBots[0]?.temp_id ?? 'tmp-bot-1' }
          : nextGroup.policy.routing_mode
      nextGroup = {
        ...nextGroup,
        member_temp_ids: nextMemberIds,
        policy: { ...nextGroup.policy, routing_mode: nextRouting },
      }
    }
    updateComposeDraft({ ...composeDraft, bots: nextBots, group: nextGroup })
    if (removed) {
      setMemberPermOverrides((prev) => {
        if (!(removed.temp_id in prev)) return prev
        const next = { ...prev }
        delete next[removed.temp_id]
        return next
      })
    }
    setSelectedDraftBotIdx((cur) => Math.min(cur, nextBots.length - 1))
  }

  const activeDraftBotIdx =
    composeDraft && composeDraft.bots.length > 0
      ? Math.min(selectedDraftBotIdx, composeDraft.bots.length - 1)
      : 0
  const activeDraftBot = composeDraft?.bots[activeDraftBotIdx] ?? null

  return (
    <header className="shrink-0 border-b border-line bg-surface px-5 py-3">
      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          handleComposeSubmit()
        }}
      >
        <div className="relative min-w-[260px] flex-1">
          <Input
            id="ai-compose-input"
            ref={composeInputRef}
            data-ai-compose-input
            value={composePrompt}
            onChange={(e) => setComposePrompt(e.target.value)}
            placeholder={t('bots.composePlaceholder')}
            aria-label={t('bots.composePlaceholder')}
            leading={<Icon name="sparkle" size={14} className="text-ink-2" />}
            trailing={
              <div className="flex items-center gap-1">
                <VoiceDictationControl
                  id="compose-assemble-prompt"
                  variant="inline-bar"
                  slot="trigger"
                  value={composePrompt}
                  onChange={setComposePrompt}
                  inputRef={composeInputRef}
                />
                <ShortcutKbd binding={bindingFor('aiCreateBotOrGroup')} />
              </div>
            }
          />
          <VoiceDictationControl
            id="compose-assemble-prompt"
            variant="inline-bar"
            slot="bar"
            value={composePrompt}
            onChange={setComposePrompt}
            inputRef={composeInputRef}
            className="mt-1"
          />
        </div>
        <Segmented
          value={composeMode}
          onValueChange={(v) => {
            if (v === 'auto' || v === 'bot' || v === 'group') setComposeMode(v)
          }}
          aria-label={t('bots.composeModeLabel')}
          data-slot="compose-mode-segmented"
        >
          <SegmentedItem value="auto" data-compose-mode="auto">
            {t('bots.composeModeAuto')}
          </SegmentedItem>
          <SegmentedItem value="bot" data-compose-mode="bot">
            {t('bots.composeModeBot')}
          </SegmentedItem>
          <SegmentedItem value="group" data-compose-mode="group">
            {t('bots.composeModeGroup')}
          </SegmentedItem>
        </Segmented>
        {composeMode === 'group' && (
          <Segmented
            value={String(composeGroupSize)}
            onValueChange={(v) => setComposeGroupSize(v === '3' ? 3 : 2)}
            aria-label={t('bots.composeGroupSizeLabel')}
            data-slot="compose-group-size"
          >
            <SegmentedItem value="2" data-compose-size="2">
              {t('bots.composeGroupSizeOption', { count: 2 })}
            </SegmentedItem>
            <SegmentedItem value="3" data-compose-size="3">
              {t('bots.composeGroupSizeOption', { count: 3 })}
            </SegmentedItem>
          </Segmented>
        )}
        <Button
          type="submit"
          size="sm"
          variant="primary"
          data-ai-compose-submit
          loading={composeLoading}
          disabled={!composePrompt.trim()}
        >
          {composeLoading ? t('bots.composeGenerating') : t('bots.composeAction')}
        </Button>
        {(composeLoading || composeDraftId !== null) && (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-compose-cancel-bar
            loading={composeCancelling}
            onClick={() => void cancelComposeDraft()}
          >
            <Icon name="close" size={13} />
            {t('bots.composeCancel')}
          </Button>
        )}
        <Button size="sm" variant="ghost" onClick={() => void createManualBot(t('bots.newBot'))}>
          <Icon name="plus" size={13} />
          {t('bots.newBot')}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          data-new-manual-group-btn
          onClick={() => setManualGroupOpen(true)}
        >
          <Icon name="users" size={13} />
          {t('bots.newGroup')}
        </Button>
      </form>
      <CreateManualGroupDialog open={manualGroupOpen} onOpenChange={setManualGroupOpen} />

      {composeError && (() => {
        const title = formatProtocolErrorMessage(composeError)
        const rawDetails = composeError.details?.trim() || null
        const details =
          rawDetails && rawDetails !== title && !isBareProtocolEnumMessage(rawDetails) ? rawDetails : null
        return (
          <div className="mt-2.5" data-slot="compose-error">
            <InlineError title={title} code={composeError.code} details={details} />
          </div>
        )
      })()}

      {composeCancelled && !composeDraft && !composeLoading && !composeError && (
        <div
          role="status"
          data-slot="compose-cancelled-notice"
          className="mt-2.5 flex items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2"
        >
          <Badge variant="neutral">{t('bots.composeCancelledBadge')}</Badge>
          <span>{t('bots.composeCancelledNotice')}</span>
        </div>
      )}

      {composeDraft && (
        <Card surface="raised" data-slot="compose-draft-card" className="mt-3 gap-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Icon name="sparkle" size={15} className="text-ink-2" />
              <span className="text-[13.5px] font-semibold text-ink">{t('bots.composeTitle')}</span>
              <Badge variant="neutral" data-compose-ready-count={composeDraft.ready_backend_count}>
                <Dot tone={composeDraft.ready_backend_count > 0 ? 'on' : 'off'} />
                {composeDraft.ready_backend_count === 1
                  ? t('bots.composeReadyBackendsOne', { count: composeDraft.ready_backend_count })
                  : t('bots.composeReadyBackends', { count: composeDraft.ready_backend_count })}
              </Badge>
            </div>
            <span className="text-[12px] text-ink-2" data-compose-rationale>
              {OFFLINE_TEMPLATE_RATIONALE_RE.test(composeDraft.rationale.trim())
                ? t('bots.composeOfflineTemplateRationale')
                : composeDraft.rationale}
            </span>
          </div>

          {composeDraft.group && (
            <div className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <Field label={t('bots.composeGroupName')}>
                  <Input
                    data-compose-draft-group-name
                    value={composeDraft.group.display_name}
                    onChange={(e) =>
                      updateComposeDraft({
                        ...composeDraft,
                        group: composeDraft.group
                          ? { ...composeDraft.group, display_name: e.target.value }
                          : null,
                      })
                    }
                  />
                </Field>
                <div className="flex flex-col gap-1.5">
                  <span className="text-[12px] font-medium text-ink-2">
                    {t('bots.composeRoutingLabel')}
                  </span>
                  <div className="flex flex-wrap gap-1.5" data-slot="compose-routing-picker">
                    {(
                      [
                        { kind: 'smart_route' as const, label: t('bots.groupRoutingSmart') },
                        { kind: 'mention_only' as const, label: t('bots.groupRoutingMention') },
                        { kind: 'lead_bot' as const, label: t('bots.groupRoutingLead') },
                      ] as const
                    ).map((opt) => {
                      const selected = composeDraft.group?.policy.routing_mode.kind === opt.kind
                      return (
                        <Button
                          key={opt.kind}
                          size="xs"
                          variant={selected ? 'primary' : 'default'}
                          data-compose-routing-mode={opt.kind}
                          aria-pressed={selected}
                          onClick={() => {
                            if (!composeDraft.group) return
                            const routing_mode =
                              opt.kind === 'smart_route'
                                ? ({ kind: 'smart_route', max_active_bots: 2 } as const)
                                : opt.kind === 'mention_only'
                                  ? ({ kind: 'mention_only' } as const)
                                  : ({
                                      kind: 'lead_bot',
                                      lead_bot_id:
                                        composeDraft.bots[0]?.temp_id ??
                                        composeDraft.group.member_temp_ids[0] ??
                                        'tmp-bot-1',
                                    } as const)
                            updateComposeDraft({
                              ...composeDraft,
                              group: {
                                ...composeDraft.group,
                                policy: { ...composeDraft.group.policy, routing_mode },
                              },
                            })
                          }}
                        >
                          {opt.label}
                        </Button>
                      )
                    })}
                  </div>
                </div>
              </div>
            </div>
          )}

          {composeDraft.bots.length > 0 && (
            <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-[11.5px] text-ink-2">
                  {composeDraft.bots.length === 1
                    ? t('bots.composeMembersHintOne', { count: composeDraft.bots.length })
                    : t('bots.composeMembersHint', { count: composeDraft.bots.length })}
                </span>
                <Button
                  type="button"
                  size="xs"
                  variant="default"
                  data-compose-add-member
                  disabled={composeDraft.bots.length >= MAX_COMPOSE_DRAFT_BOTS}
                  onClick={handleAddDraftMember}
                >
                  <Icon name="plus" size={12} />
                  {t('bots.composeAddMember')}
                </Button>
              </div>
              <div className="flex flex-wrap items-center gap-1.5" data-slot="compose-member-chips">
                {composeDraft.bots.map((member, idx) => {
                  const isSelected = idx === activeDraftBotIdx
                  const canRemove = composeDraft.bots.length > 1
                  return (
                    <div
                      key={member.temp_id}
                      className={[
                        'inline-flex items-center rounded-full transition-colors',
                        isSelected
                          ? 'border-2 border-[var(--accent)] bg-surface text-ink'
                          : 'bg-surface text-ink-2 shadow-[var(--shadow-xs)] hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <button
                        type="button"
                        data-compose-member-chip={idx}
                        aria-pressed={isSelected}
                        onClick={() => setSelectedDraftBotIdx(idx)}
                        className={[
                          'hx-focus hx-press inline-flex cursor-pointer items-center gap-1.5 rounded-full py-1 text-[12px]',
                          canRemove ? 'pl-2.5 pr-1.5' : 'px-2.5',
                          isSelected ? 'font-medium text-accent-ink' : 'text-inherit',
                        ].join(' ')}
                      >
                        <Avatar agentId={member.temp_id} name={member.display_name} size={18} />
                        <span>{stripLeadingEmoji(member.display_name)}</span>
                      </button>
                      {canRemove && (
                        <button
                          type="button"
                          data-compose-remove-member={idx}
                          aria-label={t('bots.composeRemoveMember', { name: member.display_name })}
                          onClick={() => handleRemoveDraftMember(idx)}
                          className="hx-focus mr-1 inline-flex size-5 cursor-pointer items-center justify-center rounded-full text-ink-3 hover:bg-hover-2 hover:text-ink"
                        >
                          <Icon name="close" size={11} />
                        </button>
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          )}

          {activeDraftBot && (
            <div className="flex flex-col gap-3">
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <Field label={t('bots.displayName')}>
                  <Input
                    data-compose-draft-name
                    value={activeDraftBot.display_name}
                    onChange={(e) => {
                      const nextBots = [...composeDraft.bots]
                      nextBots[activeDraftBotIdx] = {
                        ...nextBots[activeDraftBotIdx],
                        display_name: e.target.value,
                      }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </Field>
                <Field label={t('bots.soulLabel')}>
                  <div className="relative">
                    <Textarea
                      ref={draftSoulRef}
                      rows={3}
                      data-compose-draft-soul
                      value={activeDraftBot.soul_markdown}
                      placeholder={t('bots.createGroupBotSoulPlaceholder')}
                      className="pb-8"
                      onChange={(e) => {
                        const nextBots = [...composeDraft.bots]
                        nextBots[activeDraftBotIdx] = {
                          ...nextBots[activeDraftBotIdx],
                          soul_markdown: e.target.value,
                        }
                        updateComposeDraft({ ...composeDraft, bots: nextBots })
                      }}
                    />
                    <VoiceDictationControl
                      id="compose-draft-soul"
                      variant="compact-inline"
                      value={activeDraftBot.soul_markdown}
                      onChange={(next) => {
                        const nextBots = [...composeDraft.bots]
                        nextBots[activeDraftBotIdx] = { ...nextBots[activeDraftBotIdx], soul_markdown: next }
                        updateComposeDraft({ ...composeDraft, bots: nextBots })
                      }}
                      inputRef={draftSoulRef}
                    />
                  </div>
                </Field>
              </div>

              <div
                data-slot="compose-member-permissions"
                data-compose-perm-picker={activeDraftBot.temp_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
              >
                <div className="min-w-0">
                  <div className="text-[12px] font-medium text-ink">{t('bots.toolPermissionsLabel')}</div>
                  <p className="text-[11px] text-ink-3">{t('bots.toolPermissionsDesc')}</p>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  {(
                    [
                      { kind: 'standard_workspace' as const, label: t('bots.permStandardWorkspace') },
                      { kind: 'read_only' as const, label: t('bots.permReadOnly') },
                    ] as const
                  ).map((opt) => {
                    const selected = effectiveMemberPerm(activeDraftBot.temp_id) === opt.kind
                    return (
                      <Button
                        key={opt.kind}
                        type="button"
                        size="xs"
                        variant={selected ? 'primary' : 'default'}
                        data-compose-perm-option={opt.kind}
                        aria-pressed={selected}
                        onClick={() => {
                          setMemberPermOverrides((prev) => ({
                            ...prev,
                            [activeDraftBot.temp_id]: opt.kind,
                          }))
                          const nextBots = [...composeDraft.bots]
                          nextBots[activeDraftBotIdx] = {
                            ...nextBots[activeDraftBotIdx],
                            tool_permissions: { kind: opt.kind },
                          }
                          updateComposeDraft({ ...composeDraft, bots: nextBots })
                        }}
                      >
                        {opt.label}
                      </Button>
                    )
                  })}
                </div>
              </div>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-[240px] flex-1 flex-wrap items-center gap-2 text-[12px] text-ink-2">
              {activeDraftBot && (
                <div className="w-full max-w-[340px]">
                  <RouteTargetCascader
                    variant="field"
                    backends={backends}
                    backendId={activeDraftBot.recommended_slots[0]?.backend_id ?? backends[0]?.backend_id ?? 'claude-code'}
                    modelId={
                      activeDraftBot.recommended_slots[0]?.model_id ??
                      backends[0]?.available_models[0] ??
                      'default'
                    }
                    effort={activeDraftBot.recommended_slots[0]?.effort ?? null}
                    ariaLabel={t('bots.primaryRouteLabel')}
                    triggerDataAttrs={{ 'data-compose-draft-route-trigger': activeDraftBot.temp_id }}
                    onChange={({ backendId, modelId, effort }) => {
                      const nextBots = [...composeDraft.bots]
                      const cur = nextBots[activeDraftBotIdx]
                      const rest = cur.recommended_slots.slice(1)
                      const nextSlot0 = {
                        backend_id: backendId,
                        model_id: modelId,
                        effort,
                        permission_profile: cur.recommended_slots[0]?.permission_profile ?? 'standard_workspace',
                        health: cur.recommended_slots[0]?.health ?? { kind: 'ready' as const },
                      }
                      nextBots[activeDraftBotIdx] = {
                        ...cur,
                        recommended_slots: sanitizeSlotsForWire(clientMode, backends, [nextSlot0, ...rest]),
                      }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </div>
              )}
              {(activeDraftBot?.recommended_slots ?? []).slice(1).map((s, idx) => (
                <Badge key={`${s.backend_id}-${idx + 1}`} variant="line">
                  #{idx + 2} {backendDisplayName(s.backend_id)} · {s.model_id}
                </Badge>
              ))}
            </div>
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="ghost"
                data-compose-cancel
                loading={composeCancelling}
                onClick={() => void cancelComposeDraft()}
              >
                {t('bots.composeCancel')}
              </Button>
              <Button
                size="sm"
                variant="primary"
                data-compose-confirm
                disabled={!composeDraft.complete || composeCancelling}
                onClick={() => {
                  const mode = useAppStore.getState().client.mode
                  let changed = false
                  const sanitizedBots = composeDraft.bots.map((b) => {
                    const clean = sanitizeSlotsForWire(mode, backends, b.recommended_slots)
                    const chosenPerm = effectiveMemberPerm(b.temp_id)
                    const permChanged = b.tool_permissions.kind !== chosenPerm
                    const slotsChanged =
                      clean.length !== b.recommended_slots.length ||
                      clean.some(
                        (s, i) =>
                          s.backend_id !== b.recommended_slots[i]?.backend_id ||
                          s.model_id !== b.recommended_slots[i]?.model_id ||
                          (s.effort ?? null) !== (b.recommended_slots[i]?.effort ?? null),
                      )
                    if (slotsChanged || permChanged) {
                      changed = true
                      return {
                        ...b,
                        recommended_slots: clean,
                        tool_permissions: { kind: chosenPerm },
                      }
                    }
                    return b
                  })
                  if (changed) {
                    updateComposeDraft({ ...composeDraft, bots: sanitizedBots })
                  }
                  void confirmComposeDraft(true)
                }}
              >
                <Icon name="check" size={13} />
                {t('bots.composeConfirmStart')}
              </Button>
            </div>
          </div>
        </Card>
      )}
    </header>
  )
}
