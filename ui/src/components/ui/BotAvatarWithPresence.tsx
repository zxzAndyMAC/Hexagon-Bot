// D31 + D37 6-State Bot Avatar Presence System (`idle | working | queued | needs_you | error | offline`).
// Morandi muted letter-avatars (`color-mix(in oklch, color 62%, var(--ink-2))`) or custom uploaded image.
import type { CSSProperties } from 'react'
import { Camera } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { agentSwatch } from '@/colors'
import { firstGrapheme } from '@/lib/grapheme'

export type BotPresenceStatus = 'idle' | 'working' | 'queued' | 'needs_you' | 'error' | 'offline'
export type AvatarVariant = 'chip' | 'menu' | 'list' | 'cluster' | 'message' | 'draft' | 'detail'
export type CutoutBg = 'page' | 'surface' | 'inset' | 'canvas'

import type { CustomAvatarEntityKind, CustomAvatarMeta } from '@/lib/customAvatars'
export type { CustomAvatarEntityKind, CustomAvatarMeta }

const CUTOUT_VAR: Record<CutoutBg, string> = {
  page: 'var(--page)',
  surface: 'var(--surface)',
  inset: 'var(--inset)',
  canvas: 'var(--canvas)',
}

const VARIANT_SPEC: Record<
  AvatarVariant,
  { px: number; radiusClass: string; badgePx: number; fontClass: string; allowOuterRing: boolean; hideIdle: boolean }
> = {
  chip: { px: 16, radiusClass: 'rounded-full', badgePx: 6, fontClass: 'text-[8.5px]', allowOuterRing: false, hideIdle: true },
  menu: { px: 20, radiusClass: 'rounded-[6px]', badgePx: 7, fontClass: 'text-[10px]', allowOuterRing: false, hideIdle: true },
  list: { px: 24, radiusClass: 'rounded-[7px]', badgePx: 7, fontClass: 'text-[11px]', allowOuterRing: true, hideIdle: true },
  cluster: { px: 22, radiusClass: 'rounded-full', badgePx: 7, fontClass: 'text-[10px]', allowOuterRing: false, hideIdle: false },
  message: { px: 32, radiusClass: 'rounded-[9px]', badgePx: 9, fontClass: 'text-[12.5px]', allowOuterRing: true, hideIdle: false },
  draft: { px: 40, radiusClass: 'rounded-[11px]', badgePx: 11, fontClass: 'text-[15px]', allowOuterRing: false, hideIdle: true },
  detail: { px: 52, radiusClass: 'rounded-[14px]', badgePx: 13, fontClass: 'text-[19px]', allowOuterRing: true, hideIdle: false },
}

export interface BotAvatarWithPresenceProps {
  id: string
  name: string
  colorToken?: string
  customAvatar?: CustomAvatarMeta
  status?: BotPresenceStatus
  variant?: AvatarVariant
  cutoutBg?: CutoutBg
  editable?: boolean
  onEditAvatar?: () => void
  className?: string
}

export function BotAvatarWithPresence({
  id,
  name,
  colorToken,
  customAvatar,
  status = 'idle',
  variant = 'message',
  cutoutBg = 'surface',
  editable = false,
  onEditAvatar,
  className = '',
}: BotAvatarWithPresenceProps) {
  const { t } = useTranslation()
  const spec = VARIANT_SPEC[variant]
  const cutoutVar = CUTOUT_VAR[cutoutBg]
  const swatch = colorToken && colorToken.startsWith('var(') ? colorToken : agentSwatch(colorToken || id)
  const radiusClass =
    variant === 'cluster'
      ? 'rounded-full'
      : customAvatar?.shape === 'circle' && (variant === 'detail' || variant === 'draft')
        ? 'rounded-full'
        : spec.radiusClass

  const showWorkingRing = spec.allowOuterRing && spec.px >= 24 && status === 'working'
  const showBadge = !(spec.hideIdle && status === 'idle')
  const isOffline = status === 'offline'

  const avatarBoxStyle: CSSProperties = {
    width: spec.px,
    height: spec.px,
    background: customAvatar?.dataUrl
      ? 'var(--inset)'
      : `color-mix(in oklch, ${swatch} 62%, var(--ink-2))`,
    boxShadow: variant === 'cluster' ? `0 0 0 2px ${cutoutVar}` : undefined,
  }

  const badgeStyle: CSSProperties = {
    width: spec.badgePx,
    height: spec.badgePx,
    boxShadow: `0 0 0 2px ${cutoutVar}`,
  }

  const renderBadge = () => {
    if (!showBadge) return null
    if (status === 'offline') {
      return (
        <span
          aria-label={t('presence.offline')}
          style={{ ...badgeStyle, background: cutoutVar, border: '1.5px solid var(--ink-3)' }}
          className="pointer-events-none absolute -right-0.5 -bottom-0.5 rounded-full"
        />
      )
    }
    if (status === 'idle') {
      return (
        <span
          aria-label={t('presence.idle')}
          style={{ ...badgeStyle, background: 'var(--ink-3)' }}
          className="pointer-events-none absolute -right-0.5 -bottom-0.5 rounded-full"
        />
      )
    }
    if (status === 'working') {
      return (
        <span
          aria-label={t('presence.working')}
          style={{ ...badgeStyle, background: 'var(--accent)' }}
          className="pointer-events-none absolute -right-0.5 -bottom-0.5 animate-hx-pulse rounded-full"
        />
      )
    }
    if (status === 'queued') {
      return (
        <span
          aria-label={t('presence.queued')}
          style={{ ...badgeStyle, background: 'var(--ink-2)' }}
          className="pointer-events-none absolute -right-0.5 -bottom-0.5 rounded-full"
        />
      )
    }
    if (status === 'needs_you') {
      return (
        <span
          aria-label={t('presence.needsYou')}
          style={{ ...badgeStyle, background: 'var(--orange)' }}
          className="pointer-events-none absolute -right-0.5 -bottom-0.5 animate-hx-pulse-once rounded-full"
        />
      )
    }
    return (
      <span
        aria-label={t('presence.error')}
        style={{ ...badgeStyle, background: 'var(--red)' }}
        className="pointer-events-none absolute -right-0.5 -bottom-0.5 rounded-full"
      />
    )
  }

  const initial = customAvatar?.emoji || firstGrapheme(name, 'H').toUpperCase()

  return (
    <div
      data-slot="bot-avatar-presence"
      data-presence={status}
      style={{ width: spec.px, height: spec.px }}
      className={`relative inline-flex shrink-0 items-center justify-center ${className}`}
    >
      {showWorkingRing && (
        <span
          aria-hidden="true"
          className={`hx-avatar-working-ring pointer-events-none absolute -inset-[2px] ${radiusClass}`}
        />
      )}
      <div
        style={avatarBoxStyle}
        className={`relative grid size-full place-items-center overflow-hidden font-semibold text-white select-none ${radiusClass} ${isOffline ? 'opacity-[0.72]' : ''}`}
      >
        {customAvatar?.dataUrl ? (
          <img
            src={customAvatar.dataUrl}
            alt={name}
            draggable={false}
            style={{ transform: `scale(${customAvatar.zoom ?? 1})` }}
            className="size-full object-cover transition-transform duration-150"
          />
        ) : (
          <span
            data-avatar-emoji={customAvatar?.emoji || undefined}
            className={spec.fontClass}
          >
            {initial}
          </span>
        )}
        {editable && onEditAvatar && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation()
              onEditAvatar()
            }}
            aria-label={t('avatar.edit')}
            title={t('avatar.edit')}
            className="group/edit absolute inset-0 grid cursor-pointer place-items-center bg-transparent transition-colors hover:bg-scrim focus-visible:bg-scrim"
          >
            <Camera className="size-3.5 text-white opacity-0 transition-opacity group-hover/edit:opacity-100 group-focus-visible/edit:opacity-100" />
          </button>
        )}
      </div>
      {renderBadge()}
    </div>
  )
}
