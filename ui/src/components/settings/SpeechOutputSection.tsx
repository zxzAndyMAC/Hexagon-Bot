// Wave 3.5 Speech Output Settings Section (<= 340L).
// Wired into Settings -> Voice Input / Speech tab.
// Zero hardcoded vendor literals (all engine labels via i18n JSON), zero native select,
// zero plaintext API keys (Keychain redacted fingerprint only).
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, CheckCircle2, KeyRound, Play, Trash2, Volume2 } from 'lucide-react'
import type {
  DoubaoTtsResourceId,
  SpeechCredentialProvider,
  SpeechDiagnosticCode,
  TtsEngineId,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  DEFAULT_DOUBAO_ASR_RESOURCE_ID,
  DEFAULT_DOUBAO_SPEAKER_ID,
  DEFAULT_DOUBAO_TTS_RESOURCE_ID,
  diagnosticHintKey,
  DOUBAO_TTS_RESOURCE_CATALOG,
  TTS_ENGINE_CATALOG,
  validateSpeakerId,
} from '@/lib/hiringHelpers'
import { ProviderIcon } from '@/components/ProviderIcon'
import { SelectableCardIndicator, SelectableCardShell } from '@/components/ui/SelectableOptionCard'
import { StyledSelect } from '@/components/ui/native-select'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'

const KNOWN_HUMAN_DIAGNOSTIC_CODES: ReadonlySet<SpeechDiagnosticCode> = new Set([
  'ok',
  'missing_credential',
  'auth_rejected',
  'iam_key_misuse',
  'resource_speaker_mismatch',
  'rate_limited',
  'network_timeout',
  'local_fallback_active',
  'audio_device_unavailable',
  'unsupported_platform',
])

function credentialProviderForTts(engine: TtsEngineId): SpeechCredentialProvider | null {
  if (engine === 'doubao_tts3') return 'doubao_speech'
  if (engine === 'open_ai_tts') return 'open_ai_speech'
  if (engine === 'eleven_labs') return 'eleven_labs'
  return null
}

export function SpeechOutputSection() {
  const { t } = useTranslation()
  const speechConfig = useAppStore((s) => s.speechConfig)
  const speechConfigSaving = useAppStore((s) => s.speechConfigSaving)
  const speechEnrollingProvider = useAppStore((s) => s.speechEnrollingProvider)
  const speechDeletingProvider = useAppStore((s) => s.speechDeletingProvider)
  const speechRouteTestLoading = useAppStore((s) => s.speechRouteTestLoading)
  const speechRouteTestResult = useAppStore((s) => s.speechRouteTestResult)
  const refreshSpeechConfig = useAppStore((s) => s.refreshSpeechConfig)
  const enrollSpeechCredential = useAppStore((s) => s.enrollSpeechCredential)
  const deleteSpeechCredential = useAppStore((s) => s.deleteSpeechCredential)
  const saveSpeechConfig = useAppStore((s) => s.saveSpeechConfig)
  const testSpeechRoute = useAppStore((s) => s.testSpeechRoute)

  useEffect(() => {
    void refreshSpeechConfig()
  }, [refreshSpeechConfig])

  const activeTtsEngine: TtsEngineId = speechConfig?.tts_engine ?? 'doubao_tts3'
  const resourceId: DoubaoTtsResourceId = speechConfig?.doubao_config?.tts_resource_id ?? DEFAULT_DOUBAO_TTS_RESOURCE_ID
  const resolvedAsrResourceId = speechConfig?.doubao_config?.asr_resource_id?.trim() || DEFAULT_DOUBAO_ASR_RESOURCE_ID
  const persistedSpeakerId = speechConfig?.doubao_config?.default_speaker_id ?? DEFAULT_DOUBAO_SPEAKER_ID
  const allowLocalFallback = speechConfig?.allow_local_tts_fallback ?? true
  const useSseFallback = speechConfig?.doubao_config?.use_sse_fallback ?? false

  const [speakerDraft, setSpeakerDraft] = useState(persistedSpeakerId)
  const [speakerDirty, setSpeakerDirty] = useState(false)
  const displayedSpeaker = speakerDirty ? speakerDraft : persistedSpeakerId
  const speakerValidation = validateSpeakerId(displayedSpeaker)
  const speakerErrorText = speakerValidation.ok
    ? null
    : speakerValidation.reason === 'empty'
      ? t('speech.speakerErrorEmpty')
      : speakerValidation.reason === 'too_long'
        ? t('speech.speakerErrorTooLong')
        : speakerValidation.reason === 'control_char'
          ? t('speech.speakerErrorControlChar')
          : t('speech.speakerErrorSecret')

  const activeResourceItem = useMemo(
    () =>
      DOUBAO_TTS_RESOURCE_CATALOG.find((item) => item.resourceId === resourceId) ??
      DOUBAO_TTS_RESOURCE_CATALOG[0],
    [resourceId],
  )

  const keyStateForProvider = (provider: SpeechCredentialProvider | null) => {
    if (!provider) return { kind: 'local_no_key' as const }
    const entry = speechConfig?.stt_provider_key_states?.find((e) => e.provider === provider)
    return entry?.key_state ?? { kind: 'missing' as const }
  }

  const activeCredProvider = credentialProviderForTts(activeTtsEngine)
  const activeKeyState = keyStateForProvider(activeCredProvider)

  const commitSpeaker = (nextSpeaker: string) => {
    const check = validateSpeakerId(nextSpeaker)
    if (!check.ok) return
    setSpeakerDirty(false)
    setSpeakerDraft(check.trimmed)
    void saveSpeechConfig({
      doubao_config: {
        ...speechConfig?.doubao_config,
        asr_resource_id: resolvedAsrResourceId,
        tts_resource_id: resourceId,
        default_speaker_id: check.trimmed,
      },
    })
  }

  return (
    <section
      data-slot="speech-output-section"
      aria-label={t('speech.outputSectionTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Volume2 className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <div className="min-w-0">
            <h3 className="truncate text-[13px] font-semibold text-ink">{t('speech.outputSectionTitle')}</h3>
            <p className="text-[11.5px] text-ink-3">{t('speech.outputSectionDesc')}</p>
          </div>
        </div>
      </div>

      {/* TTS Engine Selection Cards */}
      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {TTS_ENGINE_CATALOG.map((eng) => {
          const selected = activeTtsEngine === eng.engineId
          return (
            <SelectableCardShell key={eng.engineId} selected={selected} className="gap-1.5 p-2.5">
              <button
                type="button"
                data-tts-engine-select={eng.engineId}
                aria-pressed={selected}
                onClick={() => void saveSpeechConfig({ tts_engine: eng.engineId })}
                className="hx-focus flex w-full cursor-pointer items-start justify-between gap-2 text-left"
              >
                <div className="flex min-w-0 flex-1 items-start gap-2">
                  <ProviderIcon iconKey={eng.iconKey} size={16} className="mt-0.5" />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1">
                      <span className="truncate text-[12.5px] font-medium text-ink">{t(eng.titleKey)}</span>
                      {eng.recommended && <Badge variant="neutral">{t('voice.recommendedBadge')}</Badge>}
                      {eng.localZeroBytes && (
                        <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">0 B</span>
                      )}
                    </div>
                    <p className="mt-0.5 text-[11px] leading-snug text-ink-3">{t(eng.descKey)}</p>
                  </div>
                </div>
                <SelectableCardIndicator selected={selected} />
              </button>

              {eng.migrationWarningKey && selected && (
                <div
                  role="status"
                  data-tts-migration-warning={eng.engineId}
                  className="flex items-start gap-1.5 rounded-[var(--r-xs)] border-l-2 border-l-[var(--orange)] bg-inset px-2 py-1 text-[11px] text-orange-ink"
                >
                  <AlertTriangle className="mt-0.5 size-3 shrink-0" />
                  <span>{t(eng.migrationWarningKey)}</span>
                </div>
              )}
            </SelectableCardShell>
          )
        })}
      </div>

      {/* Keychain Credential Enrollment (Zero Plaintext Key — Redacted Fingerprint Only) */}
      {activeCredProvider && (
        <div
          data-slot="speech-credential-row"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] ring-1 ring-line-soft"
        >
          <div className="flex min-w-0 items-center gap-2">
            <KeyRound className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
            {activeKeyState.kind === 'stored' ? (
              <span className="inline-flex items-center gap-1.5 text-ink" data-speech-key-stored={activeCredProvider}>
                <span className="size-1.5 rounded-full bg-green" aria-hidden="true" />
                <span>{t('speech.keyStoredLabel')}</span>
                <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-[11px] text-ink-2">
                  {activeKeyState.fingerprint_redacted}
                </code>
              </span>
            ) : (
              <span className="inline-flex items-center gap-1.5 text-ink-3" data-speech-key-missing={activeCredProvider}>
                <span className="size-1.5 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                <span>{t('speech.keyMissingLabel')}</span>
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {activeKeyState.kind === 'stored' && (
              <Button
                size="xs"
                variant="ghost"
                loading={speechDeletingProvider === activeCredProvider}
                disabled={
                  speechDeletingProvider === activeCredProvider ||
                  speechEnrollingProvider === activeCredProvider
                }
                data-speech-remove-btn={activeCredProvider}
                onClick={() => void deleteSpeechCredential(activeCredProvider)}
              >
                <Trash2 className="size-3" />
                <span>{t('voice.removeCredential')}</span>
              </Button>
            )}
            <Button
              size="xs"
              variant="default"
              loading={speechEnrollingProvider === activeCredProvider}
              disabled={speechDeletingProvider === activeCredProvider}
              data-speech-enroll-btn={activeCredProvider}
              onClick={() => void enrollSpeechCredential(activeCredProvider)}
            >
              {activeKeyState.kind === 'stored' ? t('speech.reEnrollKeyBtn') : t('speech.enrollKeyBtn')}
            </Button>
          </div>
        </div>
      )}

      {/* Paired (tts_resource_id, speaker_id) catalog for streaming cloud TTS */}
      {activeTtsEngine === 'doubao_tts3' && (
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2" data-slot="speech-resource-speaker-pair">
          <div className="flex flex-col gap-1">
            <span className="text-[12px] font-medium text-ink">{t('speech.resourceIdLabel')}</span>
            <StyledSelect
              size="sm"
              aria-label={t('speech.resourceIdLabel')}
              data-speech-resource-select
              value={resourceId}
              options={DOUBAO_TTS_RESOURCE_CATALOG.map((item) => ({
                value: item.resourceId,
                label: `${t(item.titleKey)} (${item.wireLabel})`,
              }))}
              onValueChange={(nextRes) => {
                const typed = nextRes as DoubaoTtsResourceId
                const firstSpeaker =
                  DOUBAO_TTS_RESOURCE_CATALOG.find((r) => r.resourceId === typed)?.speakers[0]?.speakerId ??
                  displayedSpeaker
                setSpeakerDirty(false)
                setSpeakerDraft(firstSpeaker)
                void saveSpeechConfig({
                  doubao_config: {
                    ...speechConfig?.doubao_config,
                    asr_resource_id: resolvedAsrResourceId,
                    tts_resource_id: typed,
                    default_speaker_id: firstSpeaker,
                  },
                })
              }}
            />
          </div>

          <div className="flex flex-col gap-1">
            <span className="text-[12px] font-medium text-ink">{t('speech.speakerPresetLabel')}</span>
            <StyledSelect
              size="sm"
              aria-label={t('speech.speakerPresetLabel')}
              data-speech-speaker-select
              value={
                activeResourceItem.speakers.some((s) => s.speakerId === displayedSpeaker)
                  ? displayedSpeaker
                  : '__custom__'
              }
              options={[
                ...activeResourceItem.speakers.map((s) => ({
                  value: s.speakerId,
                  label: t(s.labelKey),
                })),
                { value: '__custom__', label: t('speech.speakerCustomOption') },
              ]}
              onValueChange={(val) => {
                if (val !== '__custom__') commitSpeaker(val)
              }}
            />
          </div>

          <div className="flex flex-col gap-1 sm:col-span-2">
            <label htmlFor="hx-speech-speaker-id" className="text-[12px] font-medium text-ink">
              {t('speech.speakerIdInputLabel')}
            </label>
            <Input
              id="hx-speech-speaker-id"
              data-speech-speaker-input
              aria-describedby="hx-speech-speaker-pairing-hint"
              aria-invalid={!speakerValidation.ok ? 'true' : undefined}
              value={displayedSpeaker}
              onChange={(e) => {
                setSpeakerDirty(true)
                setSpeakerDraft(e.target.value)
              }}
              onBlur={() => commitSpeaker(displayedSpeaker)}
              placeholder={t('speech.speakerIdPlaceholder')}
              className="h-8 font-mono text-[12px]"
            />
            <p
              id="hx-speech-speaker-pairing-hint"
              data-speech-speaker-pairing-hint
              className="text-[11px] text-ink-3"
            >
              {t('speech.speakerIdPairingHint')}
            </p>
            {speakerErrorText && (
              <p role="alert" data-speech-speaker-error className="text-[11px] text-orange-ink">
                {speakerErrorText}
              </p>
            )}
          </div>

          <div className="flex items-center justify-between gap-2 sm:col-span-2">
            <span className="text-[12px] text-ink-2">{t('speech.useSseFallbackLabel')}</span>
            <Switch
              data-speech-sse-switch
              checked={useSseFallback}
              aria-label={t('speech.useSseFallbackLabel')}
              onCheckedChange={(checked) =>
                void saveSpeechConfig({
                  doubao_config: {
                    ...speechConfig?.doubao_config,
                    asr_resource_id: resolvedAsrResourceId,
                    tts_resource_id: resourceId,
                    use_sse_fallback: checked,
                  },
                })
              }
            />
          </div>
        </div>
      )}

      {/* Local Apple Speech fallback switch */}
      <div className="flex items-center justify-between gap-3 border-t border-line-soft/70 pt-2">
        <div className="min-w-0">
          <div className="text-[12.5px] font-medium text-ink">{t('speech.localFallbackLabel')}</div>
          <div className="text-[11.5px] text-ink-3">{t('speech.localFallbackDesc')}</div>
        </div>
        <Switch
          data-speech-local-fallback-switch
          checked={allowLocalFallback}
          aria-label={t('speech.localFallbackLabel')}
          onCheckedChange={(checked) => void saveSpeechConfig({ allow_local_tts_fallback: checked })}
        />
      </div>

      {/* Test Speech Route & Diagnostic Result */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft/70 pt-2.5">
        <div className="min-w-0 flex-1">
          {speechRouteTestResult && (
            <div
              role="status"
              data-slot="speech-route-test-result"
              data-diagnostic-code={speechRouteTestResult.diagnostic_code}
              className={[
                'flex items-start gap-1.5 rounded-[var(--r-xs)] px-2.5 py-1.5 text-[11.5px]',
                speechRouteTestResult.ok
                  ? 'bg-inset text-ink-2'
                  : 'border-l-2 border-l-[var(--orange)] bg-inset text-orange-ink',
              ].join(' ')}
            >
              {speechRouteTestResult.ok ? (
                <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-green-ink" />
              ) : (
                <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-orange-ink" />
              )}
              <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2">
                <span className="min-w-0 flex-1">
                  {t(diagnosticHintKey(speechRouteTestResult.diagnostic_code))}
                  {!KNOWN_HUMAN_DIAGNOSTIC_CODES.has(speechRouteTestResult.diagnostic_code) &&
                  speechRouteTestResult.summary
                    ? ` · ${speechRouteTestResult.summary}`
                    : ''}
                </span>
                {speechRouteTestResult.diagnostic_code === 'missing_credential' && activeCredProvider && (
                  <Button
                    size="xs"
                    variant="primary"
                    loading={speechEnrollingProvider === activeCredProvider}
                    data-speech-diag-enroll-btn={activeCredProvider}
                    onClick={() => void enrollSpeechCredential(activeCredProvider)}
                  >
                    {t('speech.enrollNowBtn')}
                  </Button>
                )}
              </div>
            </div>
          )}
        </div>
        <Button
          size="xs"
          variant="ink"
          loading={speechRouteTestLoading || speechConfigSaving}
          disabled={activeTtsEngine === 'doubao_tts3' && !speakerValidation.ok}
          data-speech-test-route-btn
          onClick={() => {
            if (activeTtsEngine === 'doubao_tts3' && !speakerValidation.ok) return
            void testSpeechRoute({
              kind: 'tts',
              ttsResourceId: activeTtsEngine === 'doubao_tts3' ? resourceId : null,
              speakerId: activeTtsEngine === 'doubao_tts3' ? speakerValidation.ok ? speakerValidation.trimmed : null : null,
            })
          }}
        >
          <Play className="size-3" />
          <span>{t('speech.testRouteBtn')}</span>
        </Button>
      </div>
    </section>
  )
}
