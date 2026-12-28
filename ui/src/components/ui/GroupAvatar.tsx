// D39-3 Signature 2x2 Mosaic Member Collage default Group Avatar.
// Custom group images retain a subtle bottom-right neutral `Users` corner mark so Groups vs Single Bots
// remain unmistakable in <50ms across sidebar, chat header, and Bots & Groups view.
import type { CSSProperties } from 'react'
import { Camera, Users } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { agentSwatch } from '@/colors'
import { firstGrapheme } from '@/lib/grapheme'
import type { BotPresenceStatus, CustomAvatarMeta, CutoutBg } from './BotAvatarWithPresence'

export type GroupAvatarVariant = 'list' | 'header' | 'message' | 'detail' | 'preview'

export interface GroupAvatarMember {
  id: string
  name: string
  colorToken?: string
  customAvatar?: CustomAvatarMeta
  status?: BotPresenceStatus
}

export interface GroupAvatarProps {
  name: string
  members: GroupAvatarMember[]
  customAvatar?: CustomAvatarMeta
  variant?: GroupAvatarVariant
  cutoutBg?: CutoutBg
  isStreaming?: boolean
  showStatusDot?: boolean
  editable?: boolean
  onEditAvatar?: () => void
  className?: string
}

const CUTOUT_VAR: Record<CutoutBg, string> = {
  page: 'var(--page)',
  surface: 'var(--surface)',
  inset: 'var(--inset)',
  canvas: 'var(--canvas)',
}

const VARIANT_SPEC: Record<
  GroupAvatarVariant,
  {
    px: number
    radiusClass: string
    padClass: string
    gapClass: string
    cellRadiusClass: string
    cellFontClass: string
    singleFontClass: string
    dotPx: number
    usersBadgeClass: string
    usersIconClass: string
  }
> = {
  list: {
    px: 24,
    radiusClass: 'rounded-[7px]',
    padClass: 'p-[2px]',
    gapClass: 'gap-[1.5px]',
    cellRadiusClass: 'rounded-[2px]',
    cellFontClass: 'text-[6.5px] leading-none',
    singleFontClass: 'text-[10px] leading-none',
    dotPx: 6,
    usersBadgeClass: 'size-[12px]',
    usersIconClass: 'size-[7.5px]',
  },
  header: {
    px: 28,
    radiusClass: 'rounded-[8px]',
    padClass: 'p-[2px]',
    gapClass: 'gap-[1.5px]',
    cellRadiusClass: 'rounded-[2.5px]',
    cellFontClass: 'text-[7.5px] leading-none',
    singleFontClass: 'text-[11px] leading-none',
    dotPx: 6,
    usersBadgeClass: 'size-[13px]',
    usersIconClass: 'size-[8px]',
  },
  message: {
    px: 32,
    radiusClass: 'rounded-[9px]',
    padClass: 'p-[2px]',
    gapClass: 'gap-[1.5px]',
    cellRadiusClass: 'rounded-[3px]',
    cellFontClass: 'text-[8.5px] leading-none',
    singleFontClass: 'text-[12.5px] leading-none',
    dotPx: 7,
    usersBadgeClass: 'size-[14px]',
    usersIconClass: 'size-[8.5px]',
  },
  detail: {
    px: 52,
    radiusClass: 'rounded-[14px]',
    padClass: 'p-[3px]',
    gapClass: 'gap-[2px]',
    cellRadiusClass: 'rounded-[5px]',
    cellFontClass: 'text-[11px] leading-none',
    singleFontClass: 'text-[18px] leading-none',
    dotPx: 8,
    usersBadgeClass: 'size-[18px]',
    usersIconClass: 'size-[10.5px]',
  },
  preview: {
    px: 112,
    radiusClass: 'rounded-[24px]',
    padClass: 'p-[6px]',
    gapClass: 'gap-[4px]',
    cellRadiusClass: 'rounded-[10px]',
    cellFontClass: 'text-[22px] leading-none',
    singleFontClass: 'text-[36px] leading-none',
    dotPx: 10,
    usersBadgeClass: 'size-[24px]',
    usersIconClass: 'size-[13px]',
  },
}

export function GroupAvatar({
  name,
  members,
  customAvatar,
  variant = 'list',
  cutoutBg = 'page',
  isStreaming = false,
  showStatusDot = true,
  editable = false,
  onEditAvatar,
  className = '',
}: GroupAvatarProps) {
  const { t } = useTranslation()
  const spec = VARIANT_SPEC[variant]
  const cutoutVar = CUTOUT_VAR[cutoutBg]
  const tiles = members.slice(0, 4)

  const hasNeedsYou = members.some((m) => m.status === 'needs_you')
  const hasWorking = isStreaming || members.some((m) => m.status === 'working')
  const statusKind: 'needs_you' | 'working' | null = hasNeedsYou ? 'needs_you' : hasWorking ? 'working' : null

  const hasCustomImage = Boolean(customAvatar?.dataUrl)
  const hasCustomEmoji = Boolean(!hasCustomImage && customAvatar?.emoji)
  const customRadius =
    (hasCustomImage || hasCustomEmoji) && customAvatar?.shape === 'circle' && (variant === 'detail' || variant === 'preview')
      ? 'rounded-full'
      : spec.radiusClass

  const renderTile = (member: GroupAvatarMember, isSingle = false) => {
    const swatch = member.colorToken && member.colorToken.startsWith('var(')
      ? member.colorToken
      : agentSwatch(member.colorToken || member.id)
    return (
      <span
        key={member.id}
        style={{
          background: member.customAvatar?.dataUrl
            ? 'var(--surface)'
            : `color-mix(in oklch, ${swatch} 62%, var(--ink-2))`,
        }}
        className={`grid size-full place-items-center overflow-hidden font-semibold text-white select-none ${spec.cellRadiusClass}`}
      >
        {member.customAvatar?.dataUrl ? (
          <img src={member.customAvatar.dataUrl} alt="" draggable={false} className="size-full object-cover" />
        ) : (
          <span className={isSingle ? spec.singleFontClass : spec.cellFontClass}>
            {member.customAvatar?.emoji || firstGrapheme(member.name, 'B').toUpperCase()}
          </span>
        )}
      </span>
    )
  }

  const renderCollage = () => {
    if (tiles.length === 0) {
      return (
        <span className="grid size-full place-items-center text-ink-3">
          <Users className="size-3.5" />
        </span>
      )
    }
    if (tiles.length === 1) return <div className="size-full">{renderTile(tiles[0], true)}</div>
    if (tiles.length === 2) {
      return <div className={`grid size-full grid-cols-2 ${spec.gapClass}`}>{tiles.map((m) => renderTile(m))}</div>
    }
    if (tiles.length === 3) {
      return (
        <div className={`flex size-full flex-col ${spec.gapClass}`}>
          <div className="flex flex-1 justify-center">
            <div className="h-full w-1/2">{renderTile(tiles[0])}</div>
          </div>
          <div className={`grid flex-1 grid-cols-2 ${spec.gapClass}`}>
            {renderTile(tiles[1])}
            {renderTile(tiles[2])}
          </div>
        </div>
      )
    }
    return <div className={`grid size-full grid-cols-2 grid-rows-2 ${spec.gapClass}`}>{tiles.map((m) => renderTile(m))}</div>
  }

  const dotStyle: CSSProperties = {
    width: spec.dotPx,
    height: spec.dotPx,
    boxShadow: `0 0 0 2px ${cutoutVar}`,
  }

  return (
    <div
      data-slot="group-avatar"
      data-group-avatar-mode={hasCustomImage ? 'custom' : hasCustomEmoji ? 'emoji' : 'mosaic'}
      style={{ width: spec.px, height: spec.px }}
      className={`relative inline-flex shrink-0 items-center justify-center ${className}`}
    >
      <div
        className={`relative size-full overflow-hidden bg-inset ring-1 ring-line-strong ${customRadius} ${
          hasCustomImage || hasCustomEmoji ? '' : spec.padClass
        }`}
      >
        {hasCustomImage ? (
          <img
            src={customAvatar!.dataUrl}
            alt={name}
            draggable={false}
            style={{ transform: `scale(${customAvatar!.zoom ?? 1})` }}
            className="size-full object-cover transition-transform duration-150"
          />
        ) : hasCustomEmoji ? (
          <span
            data-avatar-emoji={customAvatar!.emoji}
            className={`grid size-full place-items-center select-none ${spec.singleFontClass}`}
          >
            {customAvatar!.emoji}
          </span>
        ) : (
          renderCollage()
        )}

        {editable && onEditAvatar && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation()
              onEditAvatar()
            }}
            title={t('avatar.editGroup')}
            aria-label={t('avatar.editGroup')}
            className="group/edit absolute inset-0 grid cursor-pointer place-items-center bg-transparent transition-colors hover:bg-scrim focus-visible:bg-scrim"
          >
            <Camera className="size-3.5 text-white opacity-0 transition-opacity group-hover/edit:opacity-100 group-focus-visible/edit:opacity-100" />
          </button>
        )}
      </div>

      {(hasCustomImage || hasCustomEmoji) && variant !== 'preview' && (
        <span
          aria-hidden="true"
          data-group-custom-badge
          style={{ boxShadow: `0 0 0 1.5px ${cutoutVar}` }}
          className={`pointer-events-none absolute -right-0.5 -bottom-0.5 grid place-items-center rounded-full bg-surface text-ink-2 ring-1 ring-line-strong ${spec.usersBadgeClass}`}
        >
          <Users className={spec.usersIconClass} />
        </span>
      )}

      {showStatusDot && statusKind && variant !== 'preview' && (
        <span
          aria-label={statusKind === 'needs_you' ? t('presence.needsYou') : t('presence.working')}
          style={dotStyle}
          className={`pointer-events-none absolute -top-0.5 -right-0.5 rounded-full ${
            statusKind === 'needs_you' ? 'bg-orange animate-hx-pulse-once' : 'bg-accent-strong animate-hx-pulse'
          }`}
        />
      )}
    </div>
  )
}
