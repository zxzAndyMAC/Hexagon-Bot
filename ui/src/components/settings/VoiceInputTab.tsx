// Wave 3.4B D36-6 Dual-Track Voice Input Settings Tab (reuses existing `voice` nav item).
// - Top track selector: Offline Local vs Cloud Fast (strictly zero silent Local -> Cloud fallback).
// - Offline track: Scale-to-Zero honest banner + SenseVoiceSmall (~239MB), Whisper Large v3 Turbo (~547MB),
//   and Apple SpeechAnalyzer (ONLY shown when `available_on_host === true`) with download/progress/cancel/delete.
// - Cloud track: Groq Whisper Turbo, Alibaba Bailian ASR, OpenAI gpt-4o-mini-transcribe with official 16px SVG
//   and existing Model Providers credential reuse (never creates a second API key input).
// - Shared enhancement card: StyledSelect language hint, <=50 deduped hotwords, AI lightweight polish Switch.
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Cloud, Cpu, Download, HardDrive, Trash2, X } from 'lucide-react'
import {
  MAX_VOICE_CUSTOM_HOTWORDS,
  type ServiceView,
  type SpeechCredentialProvider,
  type SttEngineId,
  type SttModelStatus,
  type VoiceTrack,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { parseVoiceHotwordsInput } from '@/stores/voiceSlice'
import { formatBytes } from '@/lib/formatBytes'
import { ProviderIcon } from '@/components/ProviderIcon'
import { SelectableCardIndicator, SelectableCardShell, SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { StyledSelect } from '@/components/ui/native-select'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Spinner } from '@/components/ui/spinner'
import { Switch } from '@/components/ui/switch'
import { SpeechOutputSection } from './SpeechOutputSection'

interface LocalEngineMeta {
  engineId: SttEngineId
  titleKey: string
  descKey: string
  recommended?: boolean
  zeroDownload?: boolean
}

const LOCAL_ENGINES: LocalEngineMeta[] = [
  {
    engineId: 'sense_voice_small_local',
    titleKey: 'voice.modelSenseVoiceTitle',
    descKey: 'voice.modelSenseVoiceDesc',
    recommended: true,
  },
  {
    engineId: 'whisper_large_v3_turbo_local',
    titleKey: 'voice.modelWhisperLocalTitle',
    descKey: 'voice.modelWhisperLocalDesc',
  },
  {
    engineId: 'apple_speech_analyzer',
    titleKey: 'voice.modelAppleSpeechTitle',
    descKey: 'voice.modelAppleSpeechDesc',
    zeroDownload: true,
  },
]

interface CloudEngineMeta {
  engineId: SttEngineId
  iconKey: string
  titleKey: string
  descKey: string
  providerMatchTokens: string[]
  speechCredentialProvider?: SpeechCredentialProvider
}

const CLOUD_ENGINES: CloudEngineMeta[] = [
  {
    engineId: 'groq_whisper_turbo',
    iconKey: 'groq',
    titleKey: 'voice.modelGroqCloudTitle',
    descKey: 'voice.modelGroqCloudDesc',
    providerMatchTokens: ['groq'],
  },
  {
    engineId: 'bailian_asr',
    iconKey: 'bailian',
    titleKey: 'voice.modelBailianCloudTitle',
    descKey: 'voice.modelBailianCloudDesc',
    providerMatchTokens: ['bailian', 'dashscope', 'qwen'],
  },
  {
    engineId: 'open_ai_transcribe',
    iconKey: 'openai',
    titleKey: 'voice.modelOpenAiCloudTitle',
    descKey: 'voice.modelOpenAiCloudDesc',
    providerMatchTokens: ['openai', 'open-ai'],
  },
  {
    engineId: 'doubao_asr',
    iconKey: 'volcengine',
    titleKey: 'voice.modelDoubaoCloudTitle',
    descKey: 'voice.modelDoubaoCloudDesc',
    providerMatchTokens: ['volcengine', 'doubao'],
    speechCredentialProvider: 'doubao_speech',
  },
]

function hasConfiguredCloudKey(services: ServiceView[], tokens: string[]): boolean {
  return services.some((svc) => {
    if (!svc.enabled || svc.key_state.kind === 'missing') return false
    const hay = `${svc.preset_id ?? ''} ${svc.brand_key ?? ''} ${svc.name}`.toLowerCase()
    return tokens.some((tok) => hay.includes(tok))
  })
}

export function VoiceInputTab() {
  const { t } = useTranslation()
  const voiceSettings = useAppStore((s) => s.appSettings.voice)
  const sttModels = useAppStore((s) => s.sttModels)
  const services = useAppStore((s) => s.services)
  const speechConfig = useAppStore((s) => s.speechConfig)
  const speechEnrollingProvider = useAppStore((s) => s.speechEnrollingProvider)
  const speechDeletingProvider = useAppStore((s) => s.speechDeletingProvider)
  const enrollSpeechCredential = useAppStore((s) => s.enrollSpeechCredential)
  const deleteSpeechCredential = useAppStore((s) => s.deleteSpeechCredential)
  const refreshSttModels = useAppStore((s) => s.refreshSttModels)
  const startSttModelDownload = useAppStore((s) => s.startSttModelDownload)
  const cancelSttModelDownload = useAppStore((s) => s.cancelSttModelDownload)
  const deleteSttModel = useAppStore((s) => s.deleteSttModel)
  const updateVoiceSettings = useAppStore((s) => s.updateVoiceSettings)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

  useEffect(() => {
    void refreshSttModels()
  }, [refreshSttModels])

  const selectedTrack: VoiceTrack = voiceSettings?.enabled_track ?? 'local'
  const activeEngine = voiceSettings?.active_engine ?? null
  const languageHint = voiceSettings?.language_hint ?? 'auto'
  const aiPolishEnabled = voiceSettings?.ai_polish_enabled ?? true
  const persistedHotwords = useMemo(
    () => voiceSettings?.custom_hotwords ?? [],
    [voiceSettings?.custom_hotwords],
  )
  const persistedHotwordsStr = persistedHotwords.join(', ')

  const [hotwordsDraft, setHotwordsDraft] = useState(persistedHotwordsStr)
  const [hotwordsDirty, setHotwordsDirty] = useState(false)

  const displayedHotwords = hotwordsDirty ? hotwordsDraft : persistedHotwordsStr
  const parsedHotwords = useMemo(() => parseVoiceHotwordsInput(displayedHotwords), [displayedHotwords])

  const modelById = useMemo(() => {
    const map = new Map<SttEngineId, SttModelStatus>()
    for (const m of sttModels) map.set(m.engine_id, m)
    return map
  }, [sttModels])

  const visibleLocalEngines = useMemo(
    () =>
      LOCAL_ENGINES.filter((eng) => {
        if (eng.engineId === 'apple_speech_analyzer') {
          return Boolean(modelById.get('apple_speech_analyzer')?.available_on_host)
        }
        return true
      }),
    [modelById],
  )

  const commitHotwords = () => {
    setHotwordsDirty(false)
    const normalized = parseVoiceHotwordsInput(hotwordsDraft)
    setHotwordsDraft(normalized.join(', '))
    if (normalized.join('\0') !== persistedHotwords.join('\0')) {
      void updateVoiceSettings({ custom_hotwords: normalized })
    }
  }

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="voice-input-tab">
      {/* Top Dual-Track Mode Selector (Local Offline vs Cloud Fast — zero silent fallback) */}
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="truncate text-[13px] font-semibold text-ink">{t('voice.trackSectionTitle')}</h3>
          {activeEngine && (
            <button
              type="button"
              data-voice-clear-engine
              onClick={() => void updateVoiceSettings({ active_engine: null })}
              className="hx-focus shrink-0 cursor-pointer text-[11.5px] text-ink-3 hover:text-ink"
            >
              {t('voice.clearEngine')}
            </button>
          )}
        </div>

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <SelectableOptionCard
            data-voice-track-card="local"
            selected={selectedTrack === 'local'}
            onClick={() => void updateVoiceSettings({ enabled_track: 'local' })}
            icon={<Cpu className="size-3.5" />}
            title={t('voice.trackLocalTitle')}
            description={t('voice.trackLocalDesc')}
            badge={<Badge variant="neutral">{t('voice.badgeLocal')}</Badge>}
          />
          <SelectableOptionCard
            data-voice-track-card="cloud"
            selected={selectedTrack === 'cloud'}
            onClick={() => void updateVoiceSettings({ enabled_track: 'cloud' })}
            icon={<Cloud className="size-3.5" />}
            title={t('voice.trackCloudTitle')}
            description={t('voice.trackCloudDesc')}
            badge={<Badge variant="neutral">{t('voice.badgeCloud')}</Badge>}
          />
        </div>
      </section>

      {/* Progressive Disclosure: Local Scale-to-Zero Track */}
      {selectedTrack === 'local' && (
        <section className="flex flex-col gap-2.5" data-slot="voice-local-track">
          <div
            data-slot="voice-scale-to-zero-banner"
            className="flex items-start gap-2 rounded-[var(--r-card)] bg-inset px-3 py-2 text-[11.5px] leading-relaxed text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <HardDrive className="mt-0.5 size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
            <span>{t('voice.scaleToZeroNotice')}</span>
          </div>

          <div className="flex flex-col gap-2">
            {visibleLocalEngines.map((eng) => {
              const status = modelById.get(eng.engineId)
              const phase = status?.phase ?? (eng.zeroDownload ? { kind: 'ready' as const, installed_bytes: 0 } : { kind: 'not_installed' as const })
              const approxBytes = status?.approx_bytes ?? (eng.engineId === 'sense_voice_small_local' ? 239 * 1024 * 1024 : eng.engineId === 'whisper_large_v3_turbo_local' ? 547 * 1024 * 1024 : 0)
              const isSelected = activeEngine === eng.engineId
              const pct =
                phase.kind === 'downloading' && phase.total_bytes && phase.total_bytes > 0
                  ? Math.min(100, Math.round((phase.downloaded_bytes / phase.total_bytes) * 100))
                  : phase.kind === 'downloading'
                    ? 0
                    : 0

              return (
                <SelectableCardShell key={eng.engineId} selected={isSelected} className="gap-2 p-3">
                  <button
                    type="button"
                    data-voice-engine-select={eng.engineId}
                    aria-pressed={isSelected}
                    onClick={() =>
                      void updateVoiceSettings({ enabled_track: 'local', active_engine: eng.engineId })
                    }
                    className="hx-focus flex w-full cursor-pointer items-start justify-between gap-2 text-left"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate text-[12.5px] font-medium text-ink">{t(eng.titleKey)}</span>
                        {eng.recommended && <Badge variant="neutral">{t('voice.recommendedBadge')}</Badge>}
                        {approxBytes > 0 ? (
                          <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">
                            ~{formatBytes(approxBytes)}
                          </span>
                        ) : (
                          <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">0 B</span>
                        )}
                      </div>
                      <p className="mt-0.5 text-[11.5px] leading-snug text-ink-3">{t(eng.descKey)}</p>
                    </div>
                    <SelectableCardIndicator selected={isSelected} />
                  </button>

                  {/* Bottom-right model lifecycle status & actions */}
                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft/70 pt-2">
                    {phase.kind === 'downloading' ? (
                      <div className="flex min-w-0 flex-1 items-center gap-2" data-voice-download-progress={eng.engineId}>
                        <div className="h-[3px] min-w-0 flex-1 overflow-hidden rounded-full bg-hover-2">
                          <div className="h-full rounded-full bg-ink/75 transition-all" style={{ width: `${pct}%` }} />
                        </div>
                        <span className="shrink-0 font-mono text-[11px] text-ink-2 tabular-nums">{pct}%</span>
                        <Button
                          size="xs"
                          variant="ghost"
                          data-voice-cancel-download={eng.engineId}
                          onClick={() => void cancelSttModelDownload(eng.engineId)}
                        >
                          <X className="size-3" />
                          <span>{t('common.cancel')}</span>
                        </Button>
                      </div>
                    ) : phase.kind === 'verifying' ? (
                      <div className="flex items-center gap-1.5 text-[11.5px] text-ink-2" data-voice-verifying={eng.engineId}>
                        <Spinner size={12} />
                        <span>{t('voice.verifyingSha')}</span>
                      </div>
                    ) : phase.kind === 'ready' ? (
                      <>
                        <span className="inline-flex items-center gap-1.5 text-[11.5px] text-ink-2" data-voice-model-ready={eng.engineId}>
                          <span className="size-1.5 rounded-full bg-green" aria-hidden="true" />
                          <span>{t('voice.modelReady')}</span>
                        </span>
                        {!eng.zeroDownload && approxBytes > 0 && (
                          <Button
                            size="xs"
                            variant="ghost"
                            data-voice-delete-model={eng.engineId}
                            onClick={() => void deleteSttModel(eng.engineId)}
                          >
                            <Trash2 className="size-3" />
                            <span>{t('voice.deleteModel')}</span>
                          </Button>
                        )}
                      </>
                    ) : phase.kind === 'failed' ? (
                      <>
                        <span className="min-w-0 flex-1 truncate text-[11.5px] text-orange-ink" title={phase.reason}>
                          {phase.reason}
                        </span>
                        <Button
                          size="xs"
                          variant="default"
                          data-voice-download-model={eng.engineId}
                          onClick={() => void startSttModelDownload(eng.engineId)}
                        >
                          <Download className="size-3" />
                          <span>{t('voice.retryDownload')}</span>
                        </Button>
                      </>
                    ) : (
                      <>
                        <span className="text-[11.5px] text-ink-3">{t('voice.modelNotInstalled')}</span>
                        <Button
                          size="xs"
                          variant="default"
                          data-voice-download-model={eng.engineId}
                          onClick={() => void startSttModelDownload(eng.engineId)}
                        >
                          <Download className="size-3" />
                          <span>
                            {t('voice.downloadAndVerify', { size: formatBytes(approxBytes) })}
                          </span>
                        </Button>
                      </>
                    )}
                  </div>
                </SelectableCardShell>
              )
            })}
          </div>
        </section>
      )}

      {/* Progressive Disclosure: Cloud Track (Reuses Existing Model Providers Credentials — ZERO duplicate key input) */}
      {selectedTrack === 'cloud' && (
        <section className="flex flex-col gap-2" data-slot="voice-cloud-track">
          {CLOUD_ENGINES.map((eng) => {
            const isSelected = activeEngine === eng.engineId
            const speechCredProvider = eng.speechCredentialProvider
            const keyReady = speechCredProvider
              ? Boolean(
                  speechConfig?.stt_provider_key_states?.some(
                    (entry) => entry.provider === speechCredProvider && entry.key_state.kind === 'stored',
                  ),
                )
              : hasConfiguredCloudKey(services, eng.providerMatchTokens)
            return (
              <SelectableCardShell key={eng.engineId} selected={isSelected} className="gap-2 p-3">
                <button
                  type="button"
                  data-voice-engine-select={eng.engineId}
                  aria-pressed={isSelected}
                  onClick={() =>
                    void updateVoiceSettings({ enabled_track: 'cloud', active_engine: eng.engineId })
                  }
                  className="hx-focus flex w-full cursor-pointer items-start justify-between gap-2 text-left"
                >
                  <div className="flex min-w-0 flex-1 items-start gap-2.5">
                    <ProviderIcon iconKey={eng.iconKey} size={16} className="mt-0.5" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[12.5px] font-medium text-ink">{t(eng.titleKey)}</div>
                      <p className="mt-0.5 text-[11.5px] leading-snug text-ink-3">{t(eng.descKey)}</p>
                    </div>
                  </div>
                  <SelectableCardIndicator selected={isSelected} />
                </button>

                <div className="flex items-center justify-between gap-2 border-t border-line-soft/70 pt-2 text-[11.5px]">
                  {keyReady ? (
                    <>
                      <span className="inline-flex items-center gap-1.5 text-ink-2" data-voice-cloud-ready={eng.engineId}>
                        <span className="size-1.5 rounded-full bg-green" aria-hidden="true" />
                        <span>{speechCredProvider ? t('speech.keyStoredLabel') : t('voice.providerKeyConfigured')}</span>
                      </span>
                      {speechCredProvider && (
                        <Button
                          size="xs"
                          variant="ghost"
                          loading={speechDeletingProvider === speechCredProvider}
                          disabled={
                            speechDeletingProvider === speechCredProvider ||
                            speechEnrollingProvider === speechCredProvider
                          }
                          data-voice-remove-speech-key={eng.engineId}
                          onClick={() => void deleteSpeechCredential(speechCredProvider)}
                        >
                          <Trash2 className="size-3" />
                          <span>{t('voice.removeCredential')}</span>
                        </Button>
                      )}
                    </>
                  ) : speechCredProvider ? (
                    <>
                      <span className="inline-flex items-center gap-1.5 text-ink-3" data-voice-cloud-missing={eng.engineId}>
                        <span className="size-1.5 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                        <span>{t('speech.keyMissingLabel')}</span>
                      </span>
                      <Button
                        size="xs"
                        variant="default"
                        loading={speechEnrollingProvider === speechCredProvider}
                        data-voice-enroll-speech-key={eng.engineId}
                        onClick={() => void enrollSpeechCredential(speechCredProvider)}
                      >
                        <span>{t('voice.enrollSpeechKeyHere')}</span>
                      </Button>
                    </>
                  ) : (
                    <>
                      <span className="inline-flex items-center gap-1.5 text-ink-3" data-voice-cloud-missing={eng.engineId}>
                        <span className="size-1.5 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                        <span>{t('voice.providerKeyMissing')}</span>
                      </span>
                      <button
                        type="button"
                        data-voice-goto-providers={eng.engineId}
                        onClick={() => openSettingsOnTab('providers')}
                        className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 font-medium text-accent-ink hover:underline"
                      >
                        <span>{t('voice.goToProvidersKey')}</span>
                        <ArrowRight className="size-3" />
                      </button>
                    </>
                  )}
                </div>
              </SelectableCardShell>
            )
          })}
        </section>
      )}

      {/* Shared Recognition Language, Hotwords (<= 50 deduped) & AI Polish */}
      <section className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <div className="text-[12.5px] font-medium text-ink">{t('voice.languageLabel')}</div>
            <div className="text-[11.5px] text-ink-3">{t('voice.languageDesc')}</div>
          </div>
          <div className="w-[180px]">
            <StyledSelect
              aria-label={t('voice.languageLabel')}
              size="sm"
              data-voice-language-select
              value={languageHint}
              onValueChange={(v) => void updateVoiceSettings({ language_hint: v })}
              options={[
                { value: 'auto', label: t('voice.langAuto') },
                { value: 'zh-CN', label: t('voice.langZh') },
                { value: 'zh-TW', label: t('voice.langZhTw') },
                { value: 'en', label: t('voice.langEn') },
                { value: 'ja', label: t('voice.langJa') },
                { value: 'es', label: t('voice.langEs') },
                { value: 'pt', label: t('voice.langPt') },
                { value: 'fr', label: t('voice.langFr') },
              ]}
            />
          </div>
        </div>

        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <label className="text-[12.5px] font-medium text-ink" htmlFor="hx-voice-hotwords">
              {t('voice.hotwordsLabel')}
            </label>
            <span
              data-voice-hotwords-count
              className="font-mono text-[11px] text-ink-3 tabular-nums"
            >
              {parsedHotwords.length} / {MAX_VOICE_CUSTOM_HOTWORDS}
            </span>
          </div>
          <Input
            id="hx-voice-hotwords"
            data-voice-hotwords-input
            value={displayedHotwords}
            onChange={(e) => {
              setHotwordsDirty(true)
              setHotwordsDraft(e.target.value)
            }}
            onBlur={commitHotwords}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                commitHotwords()
              }
            }}
            placeholder={t('voice.hotwordsPlaceholder')}
            className="h-8 text-[12px]"
          />
          <p className="text-[11px] text-ink-3">{t('voice.hotwordsHint')}</p>
        </div>

        <div className="flex items-center justify-between gap-3 pt-1">
          <div className="min-w-0">
            <div className="text-[12.5px] font-medium text-ink">{t('voice.aiPolishLabel')}</div>
            <div className="text-[11.5px] text-ink-3">{t('voice.aiPolishDesc')}</div>
          </div>
          <Switch
            data-voice-polish-switch
            checked={aiPolishEnabled}
            aria-label={t('voice.aiPolishLabel')}
            onCheckedChange={(checked) => void updateVoiceSettings({ ai_polish_enabled: checked })}
          />
        </div>
      </section>

      <SpeechOutputSection />
    </div>
  )
}
