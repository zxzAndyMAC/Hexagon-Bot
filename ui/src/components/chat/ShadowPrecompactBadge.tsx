// ADE-CORE-P2 Wave P2-A: Unobtrusive 90% Shadow Precompact Badge.
// Shows provider TTL profile (`Anthropic 5m/1h`, `OpenAI 5m/30m/12h/24h`, `Gemini 5m/60m`)
// and shadow draft state (ready / warm-retained / 0ms cold-promoted).
import { useTranslation } from 'react-i18next'
import { Flame, Sparkles } from 'lucide-react'
import type { SessionId, ShadowPrecompactPhase } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  EMPTY_SHADOW_PRECOMPACT_STATUSES,
  formatProviderCacheProfileLabel,
} from '@/stores/codeIntelPulseSlice'
import { Badge } from '@/components/ui/badge'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'

function phaseBadgeVariant(phase: ShadowPrecompactPhase): 'ok' | 'info' | 'warn' | 'neutral' {
  switch (phase) {
    case 'ready':
      return 'info'
    case 'promoted':
      return 'ok'
    case 'generating':
    case 'scheduled':
      return 'warn'
    default:
      return 'neutral'
  }
}

export function ShadowPrecompactBadge({ sessionId }: { sessionId: SessionId | null }) {
  const { t } = useTranslation()
  const statuses = useAppStore((s) =>
    sessionId
      ? (s.shadowPrecompactBySession[sessionId] ?? EMPTY_SHADOW_PRECOMPACT_STATUSES)
      : EMPTY_SHADOW_PRECOMPACT_STATUSES,
  )

  const active = statuses[0]
  if (!active) return null
  const phase: ShadowPrecompactPhase = active.phase ?? 'idle'
  const profileLabel = formatProviderCacheProfileLabel(active.profile)
  const phaseLabel = t(`p2a.shadowPhase.${phase}`)

  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Badge
          variant={phaseBadgeVariant(phase)}
          data-slot="shadow-precompact-badge"
          data-shadow-phase={phase}
          data-shadow-profile={active.profile ?? 'anthropic5m'}
          className="cursor-default"
        >
          {phase === 'promoted' ? (
            <Sparkles className="size-3 shrink-0" />
          ) : (
            <Flame className="size-3 shrink-0" />
          )}
          <span className="hidden @[460px]:inline">{profileLabel}</span>
          <span aria-hidden="true" className="hidden @[560px]:inline">·</span>
          <span className="hidden @[560px]:inline">{phaseLabel}</span>
        </Badge>
      </TooltipTrigger>
      <TooltipContent side="bottom">
        <div className="flex flex-col gap-0.5 text-[11.5px]">
          <span className="font-medium">
            {t('p2a.shadowTooltipTitle', { profile: profileLabel })}
          </span>
          <span>{t(`p2a.shadowTooltip.${phase}`)}</span>
        </div>
      </TooltipContent>
    </Tooltip>
  )
}
