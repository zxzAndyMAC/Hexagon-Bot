// V38-DELTA-UI-EPOCH: Single-slot non-modal inline reminder & NL confirmation banner above ChatComposer.
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Sparkles } from 'lucide-react'
import type { Bot, BotId, EpochInheritMode, EpochRotationScope, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectSessionContextEpochBucket, type EpochRotationPolicyCompat } from '@/stores/sessionEpochSlice'
import { BotAvatarWithPresence, type CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { Switch } from '@/components/ui/switch'

export interface EpochConfirmBannerProps {
  sessionId: SessionId | null; isGroupChat: boolean; activeGroupMembers: Bot[]; bots: Bot[]
  resolveBotAvatar?: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  onSendNormalMessage?: (text: string) => Promise<void> | void
}

const BANNER_CLS = 'mx-auto mb-1.5 flex min-h-[38px] w-full flex-wrap items-center justify-between gap-2 rounded-[10px] bg-surface px-3 py-1.5 text-[12px] text-ink shadow-[var(--shadow-raised)] ring-1 ring-line outline-none focus-visible:ring-[var(--accent)]'
const PRIMARY_BTN = 'hx-focus cursor-pointer rounded-[6px] bg-ink px-2.5 py-1 text-[11.5px] font-medium text-page hover:opacity-90'
const OUTLINE_BTN = 'hx-focus cursor-pointer rounded-[6px] px-2 py-1 text-[11.5px] text-ink-2 ring-1 ring-line-strong hover:bg-hover hover:text-ink'
const GHOST_BTN = 'hx-focus cursor-pointer rounded-[6px] px-2 py-1 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink'

export function EpochConfirmBanner({ sessionId, isGroupChat, activeGroupMembers, bots, resolveBotAvatar, onSendNormalMessage }: EpochConfirmBannerProps) {
  const { t } = useTranslation()
  const bucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const rotateContextEpoch = useAppStore((s) => s.rotateContextEpoch)
  const setContextEpochPolicy = useAppStore((s) => s.setContextEpochPolicy)
  const dismissContextEpochBanner = useAppStore((s) => s.dismissContextEpochBanner)
  const globalPolicy = useAppStore((s) => s.globalContextEpochPolicy)
  const directBotId = useAppStore((s) => {
    if (!sessionId) return null
    const target = s.sessions.find((x) => x.session_id === sessionId)?.target ?? s.snapshots[sessionId]?.summary.target
    return target?.kind === 'direct_bot' ? target.bot_id : null
  })

  const carryToggleId = useId()
  const proposal = sessionId ? bucket.confirmProposal : null
  const reminder = sessionId && !proposal ? bucket.reminderBanner : null
  const carryOverResetKey = proposal ? `${proposal.proposalId}\0${proposal.carryOverPrompt ?? ''}` : ''
  const [carryOverChoice, setCarryOverChoice] = useState<{ key: string; enabled: boolean }>({ key: '', enabled: true })
  const includeCarryOver = carryOverChoice.key === carryOverResetKey ? carryOverChoice.enabled : true
  const setIncludeCarryOver = (enabled: boolean) => setCarryOverChoice({ key: carryOverResetKey, enabled })

  if (!sessionId || (!proposal && !reminder)) return null

  const findBot = (id?: BotId | null): Bot | null =>
    id ? (activeGroupMembers.find((b) => b.bot_id === id) ?? bots.find((b) => b.bot_id === id) ?? null) : null
  const defaultScope = (preferredBotId?: BotId | null): EpochRotationScope => {
    if (isGroupChat) return { kind: 'whole_room' }
    const resolved = preferredBotId?.trim() || directBotId || bots[0]?.bot_id || null
    return resolved ? { kind: 'single_bot', bot_id: resolved } : { kind: 'whole_room' }
  }
  const effectivePolicy: EpochRotationPolicyCompat = bucket.policyEffective ?? globalPolicy
  const defaultInherit: EpochInheritMode = effectivePolicy.default_inherit_mode ?? 'handoff_capsule'

  // Priority 1: RotationConfirmSuggested
  if (proposal) {
    const isGlobalPolicy = Boolean(proposal.pendingGlobalPolicy) || /global_policy/i.test(proposal.reason)
    const isCleanSlate = !isGlobalPolicy && proposal.inheritMode === 'clean_slate'
    const isAgentProposal = !isGlobalPolicy && (Boolean(proposal.agentBotId) || /^agent/i.test(proposal.reason))
    const isWholeOrMulti = !isGlobalPolicy && !isCleanSlate && !isAgentProposal && (proposal.scope.kind === 'whole_room' || (proposal.scope.kind === 'selected_bots' && proposal.scope.bot_ids.length >= 2))
    const memberCount = proposal.scope.kind === 'selected_bots' ? proposal.scope.bot_ids.length : Math.max(1, activeGroupMembers.length)
    const agentBot = findBot(proposal.agentBotId ?? (proposal.scope.kind === 'single_bot' ? proposal.scope.bot_id : null))

    const rawCarryOver = !isGlobalPolicy && !isAgentProposal ? (proposal.carryOverPrompt ?? '') : ''
    const carryPreviewText = rawCarryOver.trim()
    const hasUserCarryOver = carryPreviewText.length > 0

    const runRotateWithCarry = async (mode: EpochInheritMode) => {
      const shouldSendCarryOver = !isAgentProposal && hasUserCarryOver && includeCarryOver
      const res = await rotateContextEpoch({
        sessionId, scope: proposal.scope, inheritMode: mode, focusHint: proposal.focusHint,
        carryOverPrompt: null, triggerSource: isAgentProposal ? 'agent_tool' : 'natural_language_router',
      })
      if (res != null && shouldSendCarryOver && onSendNormalMessage) await onSendNormalMessage(rawCarryOver)
    }
    const runPrimary = () => {
      if (isGlobalPolicy && proposal.pendingGlobalPolicy) { dismissContextEpochBanner(sessionId, 'confirm'); void setContextEpochPolicy(null, proposal.pendingGlobalPolicy); return }
      void runRotateWithCarry(proposal.inheritMode)
    }
    const runFallback = () => {
      dismissContextEpochBanner(sessionId, 'confirm')
      if (!isGlobalPolicy && !isAgentProposal && proposal.rawUserMessage && onSendNormalMessage) void onSendNormalMessage(proposal.rawUserMessage)
    }
    const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (!e.currentTarget.contains(document.activeElement)) return
      if (e.key === 'Enter' && e.target === e.currentTarget) { e.preventDefault(); runPrimary() }
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); runFallback() }
    }

    const primaryText = isGlobalPolicy ? t('contextSegment.bannerConfirmGlobalPolicy') : isCleanSlate ? t('contextSegment.bannerConfirmClean') : isAgentProposal ? t('contextSegment.bannerAdoptProposal') : isWholeOrMulti ? t('contextSegment.bannerConfirmWholeGroup') : t('contextSegment.bannerConfirmExecute')
    const messageText = isGlobalPolicy ? t('contextSegment.bannerGlobalPolicyText') : isCleanSlate ? t('contextSegment.bannerCleanSlateText') : isAgentProposal ? t('contextSegment.bannerAgentProposalText', { member: agentBot?.display_name ?? t('contextSegment.assistantFallback') }) : isWholeOrMulti ? (hasUserCarryOver && includeCarryOver ? t('contextSegment.bannerWholeGroupCarryText', { count: memberCount }) : t('contextSegment.bannerWholeGroupText', { count: memberCount })) : t('contextSegment.bannerMediumConfidenceText')
    const secondaryText = isGlobalPolicy || isCleanSlate ? t('common.cancel') : isAgentProposal ? t('contextSegment.bannerNotNow') : isWholeOrMulti ? t('contextSegment.bannerStayCurrent') : t('contextSegment.bannerSendAsNormal')

    return (
      <div role="status" aria-live="polite" tabIndex={0} data-slot="epoch-confirm-banner" data-banner-kind="confirm" data-proposal-id={proposal.proposalId} onKeyDown={onKeyDown} style={{ maxWidth: 'var(--col-w)' }} className={BANNER_CLS}>
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {isCleanSlate ? <span className="size-1.5 shrink-0 rounded-full bg-[var(--orange)]" aria-hidden="true" /> : isAgentProposal && agentBot ? (
            <div className="size-5 shrink-0 overflow-hidden rounded-full">
              <BotAvatarWithPresence id={agentBot.bot_id} name={agentBot.display_name} colorToken={agentBot.color_token} customAvatar={resolveBotAvatar?.(agentBot.bot_id, agentBot.avatar?.hash)} status="idle" variant="list" />
            </div>
          ) : <Sparkles className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />}
          <span className="min-w-0 truncate text-ink">{messageText}</span>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <button type="button" data-banner-primary-btn onClick={runPrimary} className={PRIMARY_BTN}>{primaryText}</button>
          {isCleanSlate && (
            <button type="button" data-banner-downgrade-handoff-btn onClick={() => void runRotateWithCarry('handoff_capsule')} className={OUTLINE_BTN}>
              {t('contextSegment.bannerDowngradeHandoff')}
            </button>
          )}
          {isGlobalPolicy && proposal.pendingGlobalPolicy && (
            <button type="button" data-banner-room-only-policy-btn onClick={() => { dismissContextEpochBanner(sessionId, 'confirm'); void setContextEpochPolicy(sessionId, proposal.pendingGlobalPolicy!) }} className={OUTLINE_BTN}>
              {t('contextSegment.bannerRoomOnlyPolicy')}
            </button>
          )}
          <button type="button" data-banner-secondary-btn onClick={runFallback} className={GHOST_BTN}>{secondaryText}</button>
        </div>
        {hasUserCarryOver && (
          <div data-slot="epoch-carry-over-preview" className="flex w-full min-w-0 items-center gap-2 border-t border-line-soft pt-1.5">
            <Switch id={carryToggleId} checked={includeCarryOver} onCheckedChange={setIncludeCarryOver} aria-label={t('contextSegment.bannerCarryOverToggle')} data-banner-carry-over-toggle />
            <label htmlFor={carryToggleId} className="shrink-0 cursor-pointer text-[11px] font-medium text-ink-2">
              {includeCarryOver ? t('contextSegment.bannerCarryOverToggle') : t('contextSegment.bannerCarryOverOffHint')}
            </label>
            <span data-banner-carry-over-text title={carryPreviewText} className={`min-w-0 flex-1 truncate text-[11.5px] ${includeCarryOver ? 'text-ink-2' : 'text-ink-3 line-through'}`}>{carryPreviewText}</span>
          </div>
        )}
      </div>
    )
  }

  // Priority 2: EpochReminderSuggested (compaction count >= limit, usage %, or milestone)
  const isMilestone = /milestone|cache|idle/i.test(reminder!.reason)
  const isCompaction = !isMilestone && reminder!.compactionCount != null && reminder!.compactionCount > 0
  const hotBot = isGroupChat && reminder!.botIds.length === 1 ? findBot(reminder!.botIds[0]) : null
  const reminderText = isMilestone
    ? t('contextSegment.bannerMilestoneText')
    : isCompaction
      ? (hotBot ? t('contextSegment.bannerCompactionMemberText', { member: hotBot.display_name, count: reminder!.compactionCount }) : t('contextSegment.bannerCompactionSingleText', { count: reminder!.compactionCount }))
      : hotBot ? t('contextSegment.bannerUsageMemberText', { member: hotBot.display_name, pct: reminder!.usedPct }) : t('contextSegment.bannerUsageSingleText', { pct: reminder!.usedPct })

  const onReminderKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!e.currentTarget.contains(document.activeElement)) return
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); dismissContextEpochBanner(sessionId, 'reminder', { snooze: !isMilestone }) }
  }

  return (
    <div role="status" aria-live="polite" tabIndex={0} data-slot="epoch-confirm-banner" data-banner-kind={isMilestone ? 'milestone' : isCompaction ? 'compaction_reminder' : 'usage_reminder'} onKeyDown={onReminderKeyDown} style={{ maxWidth: 'var(--col-w)' }} className={BANNER_CLS}>
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {hotBot ? (
          <div className="size-5 shrink-0 overflow-hidden rounded-full">
            <BotAvatarWithPresence id={hotBot.bot_id} name={hotBot.display_name} colorToken={hotBot.color_token} customAvatar={resolveBotAvatar?.(hotBot.bot_id, hotBot.avatar?.hash)} status="idle" variant="list" />
          </div>
        ) : isMilestone ? <Sparkles className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" /> : (
          <span className={`size-1.5 shrink-0 rounded-full ${reminder!.usedPct >= 80 ? 'bg-[var(--orange)]' : 'bg-[var(--ink-2)]'}`} aria-hidden="true" />
        )}
        <span className="min-w-0 truncate text-ink">{reminderText}</span>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
        <button type="button" data-banner-primary-btn onClick={() => void rotateContextEpoch({ sessionId, scope: hotBot ? { kind: 'single_bot', bot_id: hotBot.bot_id } : defaultScope(reminder!.botIds[0]), inheritMode: defaultInherit, triggerSource: 'manual_ui' })} className={PRIMARY_BTN}>
          {hotBot ? t('contextSegment.bannerRefreshMemberOnly', { member: hotBot.display_name }) : t('contextSegment.newSessionCta')}
        </button>
        {hotBot && (
          <button type="button" data-banner-refresh-group-btn onClick={() => void rotateContextEpoch({ sessionId, scope: { kind: 'whole_room' }, inheritMode: defaultInherit, triggerSource: 'manual_ui' })} className={OUTLINE_BTN}>
            {t('contextSegment.bannerRefreshWholeGroup')}
          </button>
        )}
        <button type="button" data-banner-snooze-btn onClick={() => dismissContextEpochBanner(sessionId, 'reminder', { snooze: !isMilestone })} className={GHOST_BTN}>
          {isMilestone ? t('contextSegment.bannerIgnore') : t('contextSegment.bannerLater')}
        </button>
      </div>
    </div>
  )
}
