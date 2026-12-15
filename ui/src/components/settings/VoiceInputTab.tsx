// D36-6 Voice Input Settings Tab: Local & Cloud STT Engine selection (SelectableOptionCard),
// Language Hint (StyledSelect), Hotwords, AI Polish toggle, and honest runtime status notice.
import { useTranslation } from 'react-i18next'
import { Cloud, Cpu, Mic } from 'lucide-react'
import { useAppStore, type VoiceConfig } from '@/store'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { NativeSelect } from '@/components/ui/native-select'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { Badge } from '@/components/ui/badge'

const VOICE_MODELS: {
  id: string
  kind: 'local' | 'cloud'
  titleKey: string
  descKey: string
  badgeKey: string
}[] = [
  {
    id: 'sensevoice-small-local',
    kind: 'local',
    titleKey: 'voice.modelSenseVoiceTitle',
    descKey: 'voice.modelSenseVoiceDesc',
    badgeKey: 'voice.badgeLocal',
  },
  {
    id: 'whisper-large-v3-turbo-local',
    kind: 'local',
    titleKey: 'voice.modelWhisperLocalTitle',
    descKey: 'voice.modelWhisperLocalDesc',
    badgeKey: 'voice.badgeLocal',
  },
  {
    id: 'openai-whisper-cloud',
    kind: 'cloud',
    titleKey: 'voice.modelOpenAiCloudTitle',
    descKey: 'voice.modelOpenAiCloudDesc',
    badgeKey: 'voice.badgeCloud',
  },
  {
    id: 'groq-whisper-turbo-cloud',
    kind: 'cloud',
    titleKey: 'voice.modelGroqCloudTitle',
    descKey: 'voice.modelGroqCloudDesc',
    badgeKey: 'voice.badgeCloud',
  },
]

export function VoiceInputTab() {
  const { t } = useTranslation()
  const voiceConfig = useAppStore((s) => s.voiceConfig)
  const updateVoiceConfig = useAppStore((s) => s.updateVoiceConfig)

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="voice-input-tab">
      <div className="rounded-[var(--r-card)] bg-inset px-3.5 py-2.5 text-[12px] leading-relaxed text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
        <div className="flex items-center gap-2 font-medium text-ink">
          <Mic className="size-3.5 text-ink-2" />
          <span>{t('voice.honestStatusTitle')}</span>
          <Badge variant="neutral">{t('voice.runtimePendingBadge')}</Badge>
        </div>
        <p className="mt-1 text-[11.5px] text-ink-2">{t('voice.honestStatusDesc')}</p>
      </div>

      {/* STT Model Selection (D39-2 unified SelectableOptionCard) */}
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between">
          <h3 className="text-[13px] font-semibold text-ink">{t('voice.engineSectionTitle')}</h3>
          {voiceConfig.activeModelId && (
            <button
              type="button"
              onClick={() => updateVoiceConfig({ activeModelId: null })}
              className="hx-focus cursor-pointer text-[11.5px] text-ink-3 hover:text-ink"
            >
              {t('voice.clearEngine')}
            </button>
          )}
        </div>

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          {VOICE_MODELS.map((m) => (
            <SelectableOptionCard
              key={m.id}
              selected={voiceConfig.activeModelId === m.id}
              onClick={() => updateVoiceConfig({ activeModelId: m.id })}
              icon={m.kind === 'local' ? <Cpu className="size-3.5" /> : <Cloud className="size-3.5" />}
              title={t(m.titleKey)}
              description={t(m.descKey)}
              badge={<Badge variant="neutral">{t(m.badgeKey)}</Badge>}
            />
          ))}
        </div>
      </section>

      {/* Recognition Language, Hotwords & AI Polish */}
      <section className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <div className="text-[12.5px] font-medium text-ink">{t('voice.languageLabel')}</div>
            <div className="text-[11.5px] text-ink-3">{t('voice.languageDesc')}</div>
          </div>
          <div className="w-[170px]">
            <NativeSelect
              aria-label={t('voice.languageLabel')}
              value={voiceConfig.languageHint}
              onChange={(e) =>
                updateVoiceConfig({ languageHint: e.target.value as VoiceConfig['languageHint'] })
              }
              className="h-8 px-2.5 text-[12px]"
            >
              <option value="auto">{t('voice.langAuto')}</option>
              <option value="zh-en">{t('voice.langZhEn')}</option>
              <option value="zh-CN">{t('voice.langZh')}</option>
              <option value="en">{t('voice.langEn')}</option>
              <option value="ja">{t('voice.langJa')}</option>
            </NativeSelect>
          </div>
        </div>

        <div className="flex flex-col gap-1">
          <label className="text-[12.5px] font-medium text-ink" htmlFor="hx-voice-hotwords">
            {t('voice.hotwordsLabel')}
          </label>
          <Input
            id="hx-voice-hotwords"
            value={voiceConfig.hotwords}
            onChange={(e) => updateVoiceConfig({ hotwords: e.target.value })}
            placeholder={t('voice.hotwordsPlaceholder')}
            className="h-8 text-[12px]"
          />
        </div>

        <div className="flex items-center justify-between gap-3 pt-1">
          <div>
            <div className="text-[12.5px] font-medium text-ink">{t('voice.aiPolishLabel')}</div>
            <div className="text-[11.5px] text-ink-3">{t('voice.aiPolishDesc')}</div>
          </div>
          <Switch
            checked={voiceConfig.aiPolishEnabled}
            aria-label={t('voice.aiPolishLabel')}
            onCheckedChange={(checked) => updateVoiceConfig({ aiPolishEnabled: checked })}
          />
        </div>
      </section>
    </div>
  )
}
