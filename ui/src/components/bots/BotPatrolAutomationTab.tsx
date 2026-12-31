// Bot Detail Tab 4: Look-Around Patrol & Automation (StyledSelect cadence, D37 neutral pills).
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Compass, Play, Sparkles } from 'lucide-react'
import type { Bot, LookAroundCadence, LookAroundConfig } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError } from '@/transport/client'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { StyledSelect } from '@/components/ui/native-select'
import { Switch } from '@/components/ui/switch'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'

export function BotPatrolAutomationTab({ bot }: { bot: Bot }) {
  const { t } = useTranslation()
  const lookAroundSuggestions = useAppStore((s) => s.lookAroundSuggestions)
  const storeLookAroundError = useAppStore((s) => s.lookAroundErrorByBot[bot.bot_id] ?? null)
  const updateLookAroundConfig = useAppStore((s) => s.updateLookAroundConfig)
  const triggerLookAround = useAppStore((s) => s.triggerLookAround)
  const dispatchLookAroundSuggestion = useAppStore((s) => s.dispatchLookAroundSuggestion)
  const refreshLookAroundSuggestions = useAppStore((s) => s.refreshLookAroundSuggestions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)

  const [patrolling, setPatrolling] = useState(false)
  const [localErrorState, setLocalErrorState] = useState<{ botId: string; message: string | null }>({
    botId: bot.bot_id,
    message: null,
  })
  const localError = localErrorState.botId === bot.bot_id ? localErrorState.message : null
  const setLocalError = (message: string | null) =>
    setLocalErrorState({ botId: bot.bot_id, message })

  useEffect(() => {
    void refreshLookAroundSuggestions(bot.bot_id)
  }, [bot.bot_id, refreshLookAroundSuggestions])

  const botSuggestions = lookAroundSuggestions.filter(
    (s) => s.bot_id === bot.bot_id && s.status === 'pending',
  )

  const currentLookAround: LookAroundConfig = bot.look_around ?? {
    enabled: false,
    cadence: 'every2_hours',
    focus_prompt: '',
    quiet_hours_utc: null,
    max_suggestions_per_run: 3,
    last_run_at_ms: null,
  }

  const normalizedMaxSuggestions =
    currentLookAround.max_suggestions_per_run > 0 ? currentLookAround.max_suggestions_per_run : 3

  const handleToggleLookAround = async (enabled: boolean) => {
    setLocalError(null)
    try {
      const ok = await updateLookAroundConfig(bot.bot_id, {
        ...currentLookAround,
        enabled,
        max_suggestions_per_run: enabled
          ? normalizedMaxSuggestions
          : currentLookAround.max_suggestions_per_run,
      })
      if (!ok) {
        const latestErr = useAppStore.getState().lookAroundErrorByBot[bot.bot_id] ?? null
        setLocalError(latestErr ?? t('bots.lookAroundSaveError'))
      }
    } catch (err) {
      setLocalError(formatProtocolErrorMessage(normalizeProtocolError(err)))
    }
  }

  const handleCadenceChange = async (cadence: LookAroundCadence) => {
    setLocalError(null)
    try {
      const ok = await updateLookAroundConfig(bot.bot_id, {
        ...currentLookAround,
        cadence,
        max_suggestions_per_run: currentLookAround.enabled
          ? normalizedMaxSuggestions
          : currentLookAround.max_suggestions_per_run,
      })
      if (!ok) {
        const latestErr = useAppStore.getState().lookAroundErrorByBot[bot.bot_id] ?? null
        setLocalError(latestErr ?? t('bots.lookAroundSaveError'))
      }
    } catch (err) {
      setLocalError(formatProtocolErrorMessage(normalizeProtocolError(err)))
    }
  }

  const handleRunPatrol = async () => {
    setLocalError(null)
    setPatrolling(true)
    try {
      const ok = await triggerLookAround(bot.bot_id, bot.default_workspace_id ?? null)
      if (!ok) {
        const latestErr = useAppStore.getState().lookAroundErrorByBot[bot.bot_id] ?? null
        setLocalError(latestErr ?? t('bots.lookAroundSaveError'))
      }
    } catch (err) {
      setLocalError(formatProtocolErrorMessage(normalizeProtocolError(err)))
    } finally {
      setPatrolling(false)
    }
  }

  const inlineError = localError ?? storeLookAroundError

  return (
    <Card data-slot="bot-look-around-card">
      <CardHeader className="pb-2">
        <div className="flex items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2 text-[13.5px]">
            <Compass className="size-3.5 text-ink-2" />
            <span>{t('bots.lookAroundTitle')}</span>
            <Badge variant="neutral">
              <Dot tone={currentLookAround.enabled ? 'on' : 'off'} />
              {currentLookAround.enabled ? t('common.enabled') : t('common.disabled')}
            </Badge>
          </CardTitle>
          <Switch
            checked={currentLookAround.enabled}
            aria-label={t('bots.lookAroundTitle')}
            data-look-around-switch
            onCheckedChange={(checked) => void handleToggleLookAround(checked)}
          />
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 pt-0">
        <p className="text-[12px] text-ink-2">{t('bots.lookAroundDesc')}</p>

        {inlineError && (
          <div
            role="alert"
            data-look-around-error
            className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-red-tint/40 px-3 py-2 text-[12px] text-red-ink"
          >
            <span className="font-medium">{t('bots.lookAroundSaveError')}</span>
            {inlineError !== t('bots.lookAroundSaveError') && (
              <span className="ml-1.5 text-ink-2">{inlineError}</span>
            )}
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <div className="w-44">
            <StyledSelect
              aria-label={t('bots.lookAroundCadence')}
              size="sm"
              value={currentLookAround.cadence}
              onValueChange={(v) => void handleCadenceChange(v as LookAroundCadence)}
              options={[
                { value: 'manual', label: t('bots.cadenceManual') },
                { value: 'every30_minutes', label: t('bots.cadence30m') },
                { value: 'every2_hours', label: t('bots.cadence2h') },
                { value: 'daily', label: t('bots.cadence24h') },
              ]}
            />
          </div>
          <Button
            size="sm"
            variant="default"
            loading={patrolling}
            data-trigger-look-around-btn
            onClick={() => void handleRunPatrol()}
          >
            <Play className="size-3" />
            {t('bots.lookAroundRunNow')}
          </Button>
        </div>

        {botSuggestions.length > 0 && (
          <div className="flex flex-col gap-1.5 border-t border-line-soft pt-3">
            <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-3">
              <Sparkles className="size-3" />
              <span>{t('bots.lookAroundSuggestionsTitle', { count: botSuggestions.length })}</span>
            </div>
            {botSuggestions.map((sugg) => (
              <div
                key={sugg.suggestion_id}
                data-look-around-suggestion={sugg.suggestion_id}
                className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[12px] font-medium text-ink">{sugg.title}</div>
                  <div className="line-clamp-1 text-[11px] text-ink-3">{sugg.evidence_summary}</div>
                </div>
                <Button
                  size="xs"
                  variant="default"
                  data-dispatch-suggestion-btn={sugg.suggestion_id}
                  onClick={() => void dispatchLookAroundSuggestion(sugg.suggestion_id, activeSessionId)}
                >
                  {t('bots.lookAroundDispatch')}
                </Button>
              </div>
            ))}
          </div>
        )}
      </CardContent>
    </Card>
  )
}
