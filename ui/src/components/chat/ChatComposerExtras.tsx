// D35 + D36 + P0-2 + D37 Slim Composer Controls (createPortal viewport-clamped menus, zero violet):
// - Permission / Autonomy Shield Button (4 tiers, D37 caution orange/red ONLY on full_autonomy)
// - Group Reply Target selector (`smart` / `all` / individual member Bot, D37 neutral selected state + Check)
// - Quick Reply Reference bar (`ReplyReference`)
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Check, ChevronDown, Reply, Shield, ShieldAlert, ShieldCheck, Users, X } from 'lucide-react'
import type { Bot, ReplyReference } from '@hexagon/protocol-ts'
import type { GroupReplyTarget, PermissionMode } from '@/store'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'

const PERMISSION_MODES: { id: PermissionMode; labelKey: string; descKey: string }[] = [
  { id: 'read_only_plan', labelKey: 'permission.readOnly', descKey: 'permission.readOnlyDesc' },
  { id: 'controlled_approval', labelKey: 'permission.controlled', descKey: 'permission.controlledDesc' },
  { id: 'workspace_auto', labelKey: 'permission.workspaceAuto', descKey: 'permission.workspaceAutoDesc' },
  { id: 'full_autonomy', labelKey: 'permission.fullAutonomy', descKey: 'permission.fullAutonomyDesc' },
]

export function PermissionShieldControl({
  mode,
  readOnlyBot = false,
  onChange,
}: {
  mode: PermissionMode
  readOnlyBot?: boolean
  onChange: (mode: PermissionMode) => void
}) {
  const { t } = useTranslation()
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

  const isCaution = mode === 'full_autonomy'
  const permissionLevel =
    mode === 'read_only_plan'
      ? 'L0'
      : mode === 'controlled_approval'
        ? 'L1'
        : mode === 'workspace_auto'
          ? 'L2'
          : 'L3'

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-permission-shield-btn
        data-permission-level={permissionLevel}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t('permission.title')}
        title={t(`permission.${mode === 'read_only_plan' ? 'readOnly' : mode === 'controlled_approval' ? 'controlled' : mode === 'workspace_auto' ? 'workspaceAuto' : 'fullAutonomy'}`)}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] transition-colors',
          isCaution
            ? 'bg-red-tint text-red-ink ring-1 ring-line-soft'
            : open
              ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
              : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
        ].join(' ')}
      >
        {isCaution ? (
          <ShieldAlert className="size-3.5" />
        ) : mode === 'controlled_approval' ? (
          <ShieldCheck className="size-3.5" />
        ) : (
          <Shield className="size-3.5" />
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
            {PERMISSION_MODES.map((opt) => {
              const selected = mode === opt.id
              const isDanger = opt.id === 'full_autonomy'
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
                    <div className={['text-[12px] font-medium', isDanger ? 'text-red-ink' : ''].join(' ')}>
                      {t(opt.labelKey)}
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
  onChange,
}: {
  members: Bot[]
  target: GroupReplyTarget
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

  const label =
    target.mode === 'smart'
      ? t('group.targetSmart')
      : target.mode === 'all'
        ? t('group.targetAll')
        : `@${members.find((m) => m.bot_id === target.botId)?.display_name ?? target.botId}`

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-group-reply-target-btn
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus inline-flex h-[26px] cursor-pointer items-center gap-1 rounded-full px-2 text-[11.5px] transition-colors',
          open || target.mode === 'all'
            ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
            : 'bg-canvas/75 text-ink-2 hover:bg-hover-2 hover:text-ink',
        ].join(' ')}
      >
        <Users className="size-3 shrink-0" />
        <span className="max-w-[116px] truncate">{label}</span>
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
                'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
                target.mode === 'smart' ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              <span>{t('group.targetSmart')}</span>
              {target.mode === 'smart' && <Check className="size-3.5 text-ink" />}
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
