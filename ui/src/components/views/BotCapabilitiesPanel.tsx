// Per-Bot Wave 3 Capabilities, Default Workspace (#232 e2697 safe), & Look-Around Patrol Panel.
// Explicitly tracks `default_workspace_id_changed` via `updateBotSettings` so unrelated Bot edits
// never wipe `default_workspace_id` on the daemon!
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Compass, FolderGit2, Play, Sparkles } from 'lucide-react'
import type { Bot, LookAroundCadence, LookAroundConfig, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { NativeSelect } from '@/components/ui/native-select'
import { Switch } from '@/components/ui/switch'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'

export function BotCapabilitiesPanel({ bot }: { bot: Bot }) {
  const { t } = useTranslation()
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const lookAroundSuggestions = useAppStore((s) => s.lookAroundSuggestions)
  const updateBotSettings = useAppStore((s) => s.updateBotSettings)
  const updateLookAroundConfig = useAppStore((s) => s.updateLookAroundConfig)
  const triggerLookAround = useAppStore((s) => s.triggerLookAround)
  const dispatchLookAroundSuggestion = useAppStore((s) => s.dispatchLookAroundSuggestion)
  const refreshLookAroundSuggestions = useAppStore((s) => s.refreshLookAroundSuggestions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)

  const [patrolling, setPatrolling] = useState(false)
  const [savingWs, setSavingWs] = useState(false)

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

  const handleDefaultWorkspaceChange = async (nextScopeId: string) => {
    setSavingWs(true)
    try {
      await updateBotSettings(bot, {
        default_workspace_id_changed: true,
        default_workspace_id: nextScopeId ? (nextScopeId as WorkspaceScopeId) : null,
      })
    } finally {
      setSavingWs(false)
    }
  }

  const handleToggleLookAround = async (enabled: boolean) => {
    await updateLookAroundConfig(bot.bot_id, { ...currentLookAround, enabled })
  }

  const handleCadenceChange = async (cadence: LookAroundCadence) => {
    await updateLookAroundConfig(bot.bot_id, { ...currentLookAround, cadence })
  }

  const handleRunPatrol = async () => {
    setPatrolling(true)
    try {
      await triggerLookAround(bot.bot_id, bot.default_workspace_id ?? null)
    } finally {
      setPatrolling(false)
    }
  }

  return (
    <div className="mt-4 flex flex-col gap-3" data-slot="bot-w3-capabilities-panel">
      {/* Default Workspace Binding (#232 e2697 explicit-change contract) */}
      <Card>
        <CardHeader className="pb-2">
          <CardTitle className="flex items-center gap-2 text-[13px]">
            <FolderGit2 className="size-3.5 text-ink-2" />
            <span>{t('bots.defaultWorkspaceTitle')}</span>
          </CardTitle>
        </CardHeader>
        <CardContent className="flex flex-wrap items-center justify-between gap-2 pt-0">
          <p className="text-[11.5px] text-ink-2">{t('bots.defaultWorkspaceDesc')}</p>
          <div className="w-56">
            <NativeSelect
              aria-label={t('bots.defaultWorkspaceTitle')}
              data-bot-default-workspace-select
              disabled={savingWs}
              value={bot.default_workspace_id ?? ''}
              onChange={(e) => void handleDefaultWorkspaceChange(e.target.value)}
              className="h-8 text-[12px]"
            >
              <option value="">{t('bots.defaultWorkspaceNone')}</option>
              {boundWorkspaces.map((ws) => (
                <option key={ws.scope_id} value={ws.scope_id}>
                  {readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))}
                </option>
              ))}
            </NativeSelect>
          </div>
        </CardContent>
      </Card>

      {/* Look-Around Autonomous Patrol */}
      <Card data-slot="bot-look-around-card">
        <CardHeader className="pb-2">
          <div className="flex items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-[13px]">
              <Compass className="size-3.5 text-ink-2" />
              <span>{t('bots.lookAroundTitle')}</span>
              <Badge variant={currentLookAround.enabled ? 'ok' : 'neutral'}>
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
        <CardContent className="flex flex-col gap-2.5 pt-0">
          <p className="text-[11.5px] text-ink-2">{t('bots.lookAroundDesc')}</p>

          <div className="flex flex-wrap items-center gap-2">
            <div className="w-40">
              <NativeSelect
                aria-label={t('bots.lookAroundCadence')}
                value={currentLookAround.cadence}
                onChange={(e) => void handleCadenceChange(e.target.value as LookAroundCadence)}
                className="h-7 text-[12px]"
              >
                <option value="manual">{t('bots.cadenceManual')}</option>
                <option value="every30_minutes">{t('bots.cadence30m')}</option>
                <option value="every2_hours">{t('bots.cadence2h')}</option>
                <option value="daily">{t('bots.cadence24h')}</option>
              </NativeSelect>
            </div>
            <Button
              size="xs"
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
            <div className="flex flex-col gap-1.5 border-t border-line-soft pt-2">
              <div className="flex items-center gap-1.5 text-[11px] font-medium text-ink-3">
                <Sparkles className="size-3" />
                <span>{t('bots.lookAroundSuggestionsTitle', { count: botSuggestions.length })}</span>
              </div>
              {botSuggestions.map((sugg) => (
                <div
                  key={sugg.suggestion_id}
                  data-look-around-suggestion={sugg.suggestion_id}
                  className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2"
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
    </div>
  )
}
