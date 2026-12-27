// D35 + D36 + P0-2 + D37 Slim Composer Controls (createPortal viewport-clamped menus, zero violet):
// - Permission / Autonomy Shield Button (4 tiers, D37 caution orange/red ONLY on full_autonomy)
// - Group Reply Target selector (`smart` / `all` / individual member Bot, D37 neutral selected state + Check)
// - Quick Reply Reference bar (`ReplyReference`)
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Check, ChevronDown, Cpu, ExternalLink, Reply, Shield, ShieldAlert, ShieldCheck, Users, X } from 'lucide-react'
import type {
  AgentBackendStatus,
  AutonomyTier,
  Bot,
  FallbackChain,
  Group,
  GroupRoutingMode,
  ReplyReference,
  SessionId,
} from '@hexagon/protocol-ts'
import { useAppStore, type GroupReplyTarget, type PermissionMode } from '@/store'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import {
  formatEffortCapsuleLabel,
  resolveAuthoritativeDefaultEffort,
  resolveVendorReasoning,
  toDaemonWireEffort,
} from '@/lib/vendorReasoning'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'

const PERMISSION_MODES: { id: PermissionMode; level: 'L0' | 'L1' | 'L2' | 'L3'; rank: number; labelKey: string; descKey: string }[] = [
  { id: 'read_only_plan', level: 'L0', rank: 0, labelKey: 'permission.readOnly', descKey: 'permission.readOnlyDesc' },
  { id: 'controlled_approval', level: 'L1', rank: 1, labelKey: 'permission.controlled', descKey: 'permission.controlledDesc' },
  { id: 'workspace_auto', level: 'L2', rank: 2, labelKey: 'permission.workspaceAuto', descKey: 'permission.workspaceAutoDesc' },
  { id: 'full_autonomy', level: 'L3', rank: 3, labelKey: 'permission.fullAutonomy', descKey: 'permission.fullAutonomyDesc' },
]

const AUTONOMY_TIER_RANK: Record<AutonomyTier, number> = { l0: 0, l1: 1, l2: 2, l3: 3 }

function modeMeta(mode: PermissionMode) {
  return PERMISSION_MODES.find((m) => m.id === mode) ?? PERMISSION_MODES[1]
}

export function PermissionShieldControl({
  mode,
  readOnlyBot = false,
  sessionId,
  onChange,
}: {
  mode: PermissionMode
  readOnlyBot?: boolean
  sessionId?: SessionId | null
  onChange: (mode: PermissionMode) => void
}) {
  const { t } = useTranslation()
  const globalCeiling: AutonomyTier = useAppStore((s) => s.appSettings.default_autonomy_tier ?? 'l1')
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const permissionModeBySession = useAppStore((s) => s.permissionModeBySession)
  const [open, setOpen] = useState(false)
  const [prevReadOnlyBot, setPrevReadOnlyBot] = useState(readOnlyBot)
  if (prevReadOnlyBot !== readOnlyBot) {
    setPrevReadOnlyBot(readOnlyBot)
    if (readOnlyBot && open) setOpen(false)
  }
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  useLayoutEffect(() => {
    if (!open || readOnlyBot) return
    const update = () => setPos(computeUpwardPopoverStyle(triggerRef.current, 290))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open, readOnlyBot])

  useEffect(() => {
    if (!open || readOnlyBot) return
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (triggerRef.current?.contains(target) || popRef.current?.contains(target)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [open, readOnlyBot])

  if (readOnlyBot) {
    const badgeLabel = t('permission.readOnlyBotBadge')
    const badgeTooltip = t('permission.readOnlyBotTooltip')
    return (
      <span
        role="status"
        data-slot="readonly-bot-badge"
        data-permission-level="L0"
        title={badgeTooltip}
        aria-label={`${badgeLabel} — ${badgeTooltip}`}
        className="inline-flex h-[26px] items-center gap-1 rounded-[7px] bg-inset px-2 text-[11px] font-medium text-ink-2 ring-1 ring-line-soft select-none"
      >
        <Shield className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
        <span>{badgeLabel}</span>
      </span>
    )
  }

  const requestedMeta = modeMeta(mode)
  const ceilingRank = AUTONOMY_TIER_RANK[globalCeiling]
  // N5: Walk `parent_session_id` ancestor chain (cycle-guarded) to match backend `resolve_effective`.
  const resolvedSessionId = sessionId !== undefined ? sessionId : activeSessionId
  let ancestorRank = 3
  if (resolvedSessionId) {
    const findSummary = (sid: SessionId) =>
      snapshots[sid]?.summary ??
      sessions.find((x) => x.session_id === sid) ??
      archivedSessions.find((x) => x.session_id === sid)
    const visited = new Set<string>([resolvedSessionId])
    let curParent = findSummary(resolvedSessionId)?.parent_session_id ?? null
    while (curParent && !visited.has(curParent)) {
      visited.add(curParent)
      const parentSummary = findSummary(curParent)
      const parentMode = parentSummary?.permission_mode ?? permissionModeBySession[curParent]
      if (parentMode) {
        ancestorRank = Math.min(ancestorRank, modeMeta(parentMode).rank)
      }
      curParent = parentSummary?.parent_session_id ?? null
    }
  }
  const effectiveCeilingRank = Math.min(ceilingRank, ancestorRank)
  const effectiveRank = Math.min(requestedMeta.rank, effectiveCeilingRank)
  const effectiveMeta = PERMISSION_MODES[effectiveRank] ?? PERMISSION_MODES[1]
  const effectiveMode = effectiveMeta.id
  const isClampedByCeiling = effectiveRank < requestedMeta.rank
  const isCaution = effectiveMode === 'full_autonomy'
  const effectiveLabel = t(effectiveMeta.labelKey)
  const requestedLabel = t(requestedMeta.labelKey)
  const ceilingLevel = (PERMISSION_MODES[effectiveCeilingRank]?.level ?? globalCeiling.toUpperCase())
  const shieldTooltip = isClampedByCeiling
    ? t('permission.clampedTooltip', {
        effective: effectiveLabel,
        requested: requestedLabel,
        ceiling: ceilingLevel,
      })
    : effectiveLabel

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-permission-shield-btn
        data-permission-level={effectiveMeta.level}
        data-permission-session-level={requestedMeta.level}
        data-permission-clamped={isClampedByCeiling ? 'true' : undefined}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={isClampedByCeiling ? shieldTooltip : t('permission.title')}
        title={shieldTooltip}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus relative inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] transition-colors',
          isCaution
            ? 'bg-red-tint text-red-ink ring-1 ring-line-soft'
            : open
              ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
              : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
        ].join(' ')}
      >
        {isCaution ? (
          <ShieldAlert className="size-3.5" />
        ) : effectiveMode === 'controlled_approval' ? (
          <ShieldCheck className="size-3.5" />
        ) : (
          <Shield className="size-3.5" />
        )}
        {isClampedByCeiling && (
          <span
            data-permission-clamped-dot
            aria-hidden="true"
            className="absolute top-0.5 right-0.5 size-1.5 rounded-full bg-orange"
          />
        )}
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="menu"
            data-slot="permission-shield-menu"
            className="hx-reveal z-[80] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="px-2 py-1 text-[10.5px] font-semibold text-ink-3">{t('permission.title')}</div>
            {isClampedByCeiling && (
              <div
                data-permission-clamp-notice
                className="mx-1 mb-1 rounded-[7px] bg-inset px-2 py-1.5 text-[11px] leading-snug text-ink-2 ring-1 ring-line-soft"
              >
                {t('permission.clampedBanner', {
                  effective: effectiveLabel,
                  requested: requestedLabel,
                  ceiling: ceilingLevel,
                })}
              </div>
            )}
            {PERMISSION_MODES.map((opt) => {
              const selected = effectiveMode === opt.id
              const isDanger = opt.id === 'full_autonomy'
              const aboveGlobal = opt.rank > ceilingRank && opt.rank >= 2
              return (
                <button
                  key={opt.id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={selected}
                  data-permission-option={opt.id}
                  onClick={() => {
                    onChange(opt.id)
                    setOpen(false)
                  }}
                  className={[
                    'flex w-full cursor-pointer items-start justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                    selected
                      ? isDanger
                        ? 'bg-red-tint text-red-ink'
                        : 'bg-hover-2 text-ink'
                      : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className={['text-[12px] font-medium', isDanger ? 'text-red-ink' : ''].join(' ')}>
                        {t(opt.labelKey)}
                      </span>
                      {aboveGlobal && (
                        <span className="rounded bg-inset px-1 py-0.5 text-[10px] text-ink-3 ring-1 ring-line-soft">
                          {t('permission.requiresGlobalRaise')}
                        </span>
                      )}
                    </div>
                    <div className="text-[10.5px] text-ink-3">{t(opt.descKey)}</div>
                  </div>
                  {selected && <Check className={`mt-0.5 size-3.5 shrink-0 ${isDanger ? 'text-red-ink' : 'text-ink'}`} />}
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </div>
  )
}

export function GroupReplyTargetControl({
  members,
  target,
  routingMode = null,
  onChange,
}: {
  members: Bot[]
  target: GroupReplyTarget
  routingMode?: GroupRoutingMode | null
  onChange: (target: GroupReplyTarget) => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  useLayoutEffect(() => {
    if (!open) return
    const update = () => setPos(computeUpwardPopoverStyle(triggerRef.current, 240))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (triggerRef.current?.contains(node) || popRef.current?.contains(node)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [open])

  const defaultModeLabel = (() => {
    if (routingMode?.kind === 'mention_only') return t('bots.groupRoutingMention')
    if (routingMode?.kind === 'lead_bot') {
      const rawLeadName = members.find((m) => m.bot_id === routingMode.lead_bot_id)?.display_name
      const leadName = rawLeadName ? stripLeadingEmoji(rawLeadName) : null
      return leadName ? `${t('bots.groupRoutingLead')} · ${leadName}` : t('bots.groupRoutingLead')
    }
    return t('bots.groupRoutingSmart')
  })()

  const label =
    target.mode === 'smart'
      ? defaultModeLabel
      : target.mode === 'all'
        ? t('group.targetAll')
        : `@${stripLeadingEmoji(members.find((m) => m.bot_id === target.botId)?.display_name ?? target.botId)}`

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-group-reply-target-btn
        data-group-routing-mode={routingMode?.kind ?? 'smart_route'}
        title={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus inline-flex h-[26px] max-w-[200px] cursor-pointer items-center gap-1 rounded-full px-2 text-[11.5px] transition-colors',
          open || target.mode === 'all'
            ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
            : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
        ].join(' ')}
      >
        <Users className="size-3 shrink-0" />
        <span className="max-w-[164px] truncate">{label}</span>
        <ChevronDown className="size-3 shrink-0 text-ink-3" />
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="menu"
            data-slot="group-reply-target-menu"
            className="hx-reveal z-[80] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <button
              type="button"
              role="menuitemradio"
              aria-checked={target.mode === 'smart'}
              data-group-reply-option="smart"
              onClick={() => {
                onChange({ mode: 'smart' })
                setOpen(false)
              }}
              className={[
                'flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 text-[12px]',
                target.mode === 'smart' ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              <span className="truncate">{defaultModeLabel}</span>
              {target.mode === 'smart' && <Check className="size-3.5 shrink-0 text-ink" />}
            </button>
            <button
              type="button"
              role="menuitemradio"
              aria-checked={target.mode === 'all'}
              data-group-reply-option="all"
              onClick={() => {
                onChange({ mode: 'all' })
                setOpen(false)
              }}
              className={[
                'mt-0.5 flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
                target.mode === 'all' ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              <span>{t('group.targetAll')}</span>
              {target.mode === 'all' && <Check className="size-3.5 text-ink" />}
            </button>
            <div className="my-1 border-t border-line-soft" />
            {members.map((m) => {
              const active = target.mode === 'bot' && target.botId === m.bot_id
              return (
                <button
                  key={m.bot_id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={active}
                  data-group-reply-option={m.bot_id}
                  onClick={() => {
                    onChange({ mode: 'bot', botId: m.bot_id })
                    setOpen(false)
                  }}
                  className={[
                    'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
                    active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <span className="truncate">@{m.display_name}</span>
                  {active && <Check className="size-3.5 text-ink" />}
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </div>
  )
}

export function GroupMemberRoutesCapsule({
  group,
  members,
  backends,
  fallbackChains,
  strictAppliedEffort,
}: {
  group: Group
  members: Bot[]
  backends: AgentBackendStatus[]
  fallbackChains: FallbackChain[]
  strictAppliedEffort: boolean
}) {
  const { t } = useTranslation()
  const selectBot = useAppStore((s) => s.selectBot)
  const selectGroup = useAppStore((s) => s.selectGroup)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  useLayoutEffect(() => {
    if (!open) return
    const update = () => setPos(computeUpwardPopoverStyle(triggerRef.current, 320))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (triggerRef.current?.contains(node) || popRef.current?.contains(node)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [open])

  const summaryLabel = t('group.perBotRoutesCapsule', { count: members.length })

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-group-routes-capsule
        aria-haspopup="dialog"
        aria-expanded={open}
        title={summaryLabel}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus inline-flex h-[26px] cursor-pointer items-center gap-1 rounded-full px-2 text-[11.5px] transition-colors',
          open
            ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
            : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
        ].join(' ')}
      >
        <Cpu className="size-3 shrink-0 text-ink-3" />
        <span className="max-w-[180px] truncate">{summaryLabel}</span>
        <ChevronDown className="size-3 shrink-0 text-ink-3" />
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="dialog"
            aria-label={t('group.memberRoutesTitle')}
            data-slot="group-routes-popover"
            className="hx-reveal z-[80] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-card)] bg-surface p-2 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-1.5 flex items-center justify-between gap-2 px-1">
              <span className="text-[11px] font-semibold text-ink-2">
                {t('group.memberRoutesTitle')}
              </span>
              <button
                type="button"
                data-group-routes-open-group
                onClick={() => {
                  selectGroup(group.group_id)
                  setActiveView('bots')
                  setOpen(false)
                }}
                className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1.5 py-0.5 text-[11px] font-medium text-accent-ink hover:bg-hover"
              >
                <span>{t('group.manageGroupRoutes')}</span>
                <ExternalLink className="size-3" />
              </button>
            </div>

            <div className="flex flex-col gap-1">
              {members.map((member) => {
                const chain = fallbackChains.find((c) => c.chain_id === member.fallback_chain_id)
                const slot0 = chain?.slots[0]
                let backendId = slot0?.backend_id ?? ''
                let modelId = slot0?.model_id ?? ''
                let effortLabel: string | null = null

                if (strictAppliedEffort) {
                  if (!backendId) backendId = backends[0]?.backend_id ?? ''
                  const backend = backends.find((b) => b.backend_id === backendId)
                  if (!modelId) modelId = backend?.available_models[0] ?? 'default'
                  const desc = backend?.model_descriptors?.find((m) => m.id === modelId) ?? { id: modelId }
                  const spec = resolveVendorReasoning(desc, backendId, backend?.brand_key, {
                    strictAuthoritative: true,
                  })
                  const resolvedEffort =
                    slot0?.effort != null
                      ? toDaemonWireEffort(desc, slot0.effort)
                      : resolveAuthoritativeDefaultEffort(desc)
                  effortLabel = formatEffortCapsuleLabel(spec, resolvedEffort, false)
                } else {
                  const eff = resolveEffectiveBotRoute(member, fallbackChains, backends)
                  backendId = eff.backendId
                  modelId = eff.modelId
                  const backend = backends.find((b) => b.backend_id === backendId)
                  const desc = backend?.model_descriptors?.find((m) => m.id === modelId) ?? { id: modelId }
                  const spec = resolveVendorReasoning(desc, backendId, backend?.brand_key)
                  effortLabel = formatEffortCapsuleLabel(spec, eff.effort, false)
                }

                const backend = backends.find((b) => b.backend_id === backendId)
                const backendLabel = backend?.display_name ?? backendId
                const modelDesc = backend?.model_descriptors?.find((m) => m.id === modelId)
                const modelLabel = modelDesc?.display_name || modelId
                const routeParts = [backendLabel, modelLabel, effortLabel].filter(Boolean).join(' · ')

                return (
                  <button
                    key={member.bot_id}
                    type="button"
                    data-group-route-member={member.bot_id}
                    onClick={() => {
                      selectBot(member.bot_id)
                      setActiveView('bots')
                      setOpen(false)
                    }}
                    className="hx-focus flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] bg-inset/70 px-2 py-1.5 text-left transition-colors hover:bg-hover"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[12px] font-medium text-ink">{member.display_name}</div>
                      <div
                        data-group-route-summary={member.bot_id}
                        className="truncate font-mono text-[11px] text-ink-3"
                      >
                        {routeParts}
                      </div>
                    </div>
                    <ExternalLink className="size-3 shrink-0 text-ink-3" />
                  </button>
                )
              })}
            </div>
          </div>,
          document.body,
        )}
    </div>
  )
}

// oxlint-disable-next-line react/only-export-components
export function formatReplyExcerptForDisplay(excerpt: string): string {
  const cleaned = excerpt
    .replace(/^[ \t]*(?:`{3,}|~{3,})[^\r\n]*$/gm, '')
    .replace(
      /!?\[([^\]]+)\]\((?:<[^>\r\n]+>|(?:[^()\s]|\([^()\s]*\))+)(?:\s+(?:"[^"]*"|'[^']*'))?\)/g,
      '$1',
    )
    .replace(/^[ \t]*(?:>\s+|#{1,6}\s+|[-*+]\s+|\d+\.\s+)+/gm, '')
    .replace(/`+/g, '')
    .replace(/\*\*|__|~~|\*/g, '')
    .replace(/\s+/g, ' ')
    .trim()
  return cleaned || excerpt.replace(/\s+/g, ' ').trim()
}

export function QuickReplyBar({
  replyTo,
  onClear,
}: {
  replyTo: ReplyReference | null
  onClear: () => void
}) {
  const { t } = useTranslation()
  if (!replyTo) return null
  return (
    <div
      data-slot="quick-reply-bar"
      className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--accent)] bg-inset px-2.5 py-1.5 text-[11.5px]"
    >
      <div className="flex min-w-0 items-center gap-1.5 text-ink-2">
        <Reply className="size-3.5 shrink-0 text-ink-3" />
        <span className="shrink-0 font-medium text-ink">{t('chat.replyingTo', { author: replyTo.author_display === 'User' ? t('common.you') : replyTo.author_display })}</span>
        <span className="truncate text-ink-3">{formatReplyExcerptForDisplay(replyTo.excerpt)}</span>
      </div>
      <button
        type="button"
        aria-label={t('common.cancel')}
        data-quick-reply-clear
        onClick={onClear}
        className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
      >
        <X className="size-3" />
      </button>
    </div>
  )
}
