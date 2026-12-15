// D35 + D36 Slim Composer Controls:
// - Permission / Autonomy Shield Button (4 tiers, honest orange/red warning on full_autonomy)
// - Group Reply Target selector (`smart` / `all` / individual member Bot)
// - Voice Input Mic Button (guides cleanly to Settings > Voice Input when unconfigured — never fabricates STT!)
// - Quick Reply Reference bar (`ReplyReference`)
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Mic, Reply, Shield, ShieldAlert, Users, X } from 'lucide-react'
import type { Bot, ReplyReference } from '@hexagon/protocol-ts'
import type { GroupReplyTarget, PermissionMode } from '@/store'
import { toastInfo } from '@/toast'

const PERMISSION_MODES: { id: PermissionMode; labelKey: string; descKey: string }[] = [
  { id: 'read_only_plan', labelKey: 'permission.readOnly', descKey: 'permission.readOnlyDesc' },
  { id: 'controlled_approval', labelKey: 'permission.controlled', descKey: 'permission.controlledDesc' },
  { id: 'workspace_auto', labelKey: 'permission.workspaceAuto', descKey: 'permission.workspaceAutoDesc' },
  { id: 'full_autonomy', labelKey: 'permission.fullAutonomy', descKey: 'permission.fullAutonomyDesc' },
]

export function PermissionShieldControl({
  mode,
  onChange,
}: {
  mode: PermissionMode
  onChange: (mode: PermissionMode) => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const wrapRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false)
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

  const isCaution = mode === 'full_autonomy'

  return (
    <div ref={wrapRef} className="relative">
      <button
        type="button"
        data-permission-shield-btn
        aria-label={t('permission.title')}
        title={t(`permission.${mode === 'read_only_plan' ? 'readOnly' : mode === 'controlled_approval' ? 'controlled' : mode === 'workspace_auto' ? 'workspaceAuto' : 'fullAutonomy'}`)}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] transition-colors',
          isCaution
            ? 'bg-orange-tint text-orange-ink'
            : 'text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        {isCaution ? <ShieldAlert className="size-3.5" /> : <Shield className="size-3.5" />}
      </button>

      {open && (
        <div
          role="menu"
          data-slot="permission-shield-menu"
          className="hx-reveal absolute bottom-[calc(100%+8px)] left-0 z-50 w-[260px] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <div className="px-2 py-1 text-[10.5px] font-semibold text-ink-3">{t('permission.title')}</div>
          {PERMISSION_MODES.map((opt) => (
            <button
              key={opt.id}
              type="button"
              role="menuitemradio"
              aria-checked={mode === opt.id}
              data-permission-option={opt.id}
              onClick={() => {
                onChange(opt.id)
                setOpen(false)
              }}
              className={[
                'flex w-full cursor-pointer items-start justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left',
                mode === opt.id ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              <div className="min-w-0">
                <div className={['text-[12px] font-medium', opt.id === 'full_autonomy' ? 'text-orange-ink' : ''].join(' ')}>
                  {t(opt.labelKey)}
                </div>
                <div className="text-[10.5px] text-ink-3">{t(opt.descKey)}</div>
              </div>
              {mode === opt.id && <Check className="mt-0.5 size-3.5 shrink-0 text-accent-ink" />}
            </button>
          ))}
        </div>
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
  const wrapRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    return () => document.removeEventListener('mousedown', onDown)
  }, [open])

  const label =
    target.mode === 'smart'
      ? t('group.targetSmart')
      : target.mode === 'all'
        ? t('group.targetAll')
        : `@${members.find((m) => m.bot_id === target.botId)?.display_name ?? target.botId}`

  return (
    <div ref={wrapRef} className="relative">
      <button
        type="button"
        data-group-reply-target-btn
        onClick={() => setOpen((v) => !v)}
        className="hx-focus inline-flex h-[26px] cursor-pointer items-center gap-1 rounded-[7px] bg-inset px-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink"
      >
        <Users className="size-3" />
        <span className="max-w-[110px] truncate">{label}</span>
      </button>

      {open && (
        <div
          role="menu"
          className="hx-reveal absolute bottom-[calc(100%+8px)] left-0 z-50 w-[210px] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <button
            type="button"
            onClick={() => {
              onChange({ mode: 'smart' })
              setOpen(false)
            }}
            className={[
              'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
              target.mode === 'smart' ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover',
            ].join(' ')}
          >
            <span>{t('group.targetSmart')}</span>
            {target.mode === 'smart' && <Check className="size-3.5 text-accent-ink" />}
          </button>
          <button
            type="button"
            onClick={() => {
              onChange({ mode: 'all' })
              setOpen(false)
            }}
            className={[
              'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
              target.mode === 'all' ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover',
            ].join(' ')}
          >
            <span>{t('group.targetAll')}</span>
            {target.mode === 'all' && <Check className="size-3.5 text-accent-ink" />}
          </button>
          <div className="my-1 border-t border-line-soft" />
          {members.map((m) => {
            const active = target.mode === 'bot' && target.botId === m.bot_id
            return (
              <button
                key={m.bot_id}
                type="button"
                onClick={() => {
                  onChange({ mode: 'bot', botId: m.bot_id })
                  setOpen(false)
                }}
                className={[
                  'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2 py-1.5 text-[12px]',
                  active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover',
                ].join(' ')}
              >
                <span className="truncate">@{m.display_name}</span>
                {active && <Check className="size-3.5 text-accent-ink" />}
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}

export function VoiceMicButton({
  configuredModelId,
  onOpenVoiceSettings,
}: {
  configuredModelId: string | null
  onOpenVoiceSettings: () => void
}) {
  const { t } = useTranslation()
  const handleClick = () => {
    if (!configuredModelId) {
      toastInfo(t('voice.notConfiguredToast'))
      onOpenVoiceSettings()
      return
    }
    // Honest boundary: local audio capture / server STT runtime is pending Wave 3.2A; never fabricate transcription.
    toastInfo(t('voice.engineSelectedPendingRuntime', { model: configuredModelId }))
  }

  return (
    <button
      type="button"
      data-voice-mic-btn
      aria-label={t('voice.micAria')}
      title={configuredModelId ? t('voice.micConfiguredTitle', { model: configuredModelId }) : t('voice.micUnconfiguredTitle')}
      onClick={handleClick}
      className="hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
    >
      <Mic className="size-3.5" />
    </button>
  )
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
      className="mb-2 flex items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--accent)] bg-inset px-2.5 py-1.5 text-[11.5px]"
    >
      <div className="flex min-w-0 items-center gap-1.5 text-ink-2">
        <Reply className="size-3.5 shrink-0 text-ink-3" />
        <span className="shrink-0 font-medium text-ink">{t('chat.replyingTo', { author: replyTo.author_display })}</span>
        <span className="truncate text-ink-3">{replyTo.excerpt}</span>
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
