// Reusable Wave 3.5 PersonaOverlay Control (<= 220L).
// Enforces UTF-8 byte counter & validation (<= 1,024 B), calm_mode override (emotion = 1.0, clears tone_hint),
// accessible emotion_scale_tenths (10..=15 -> 1.0..=1.5) range slider, permanent honest micro-notice,
// and compact-inline dictation.
import { useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { Info } from 'lucide-react'
import {
  MAX_BOT_EMOTION_SCALE_TENTHS,
  MAX_PERSONA_STYLE_BYTES,
  MIN_BOT_EMOTION_SCALE_TENTHS,
  type BotVoiceProfile,
  type PersonaOverlay,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  clampEmotionScaleTenths,
  DEFAULT_DOUBAO_SPEAKER_ID,
  DEFAULT_DOUBAO_TTS_RESOURCE_ID,
  normalizePersonaOverlay,
  validatePersonaStyleMarkdown,
} from '@/lib/hiringHelpers'
import { Switch } from '@/components/ui/switch'
import { Textarea } from '@/components/ui/input'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

export interface PersonaToggleControlProps {
  idPrefix: string
  value: PersonaOverlay | null | undefined
  onChange: (next: PersonaOverlay) => void
  disabled?: boolean
  compact?: boolean
}

export function PersonaToggleControl({
  idPrefix,
  value,
  onChange,
  disabled = false,
  compact = false,
}: PersonaToggleControlProps) {
  const { t } = useTranslation()
  const speechConfig = useAppStore((s) => s.speechConfig)
  const styleRef = useRef<HTMLTextAreaElement | null>(null)
  const persona = normalizePersonaOverlay(value)
  const validation = validatePersonaStyleMarkdown(persona.style_markdown ?? '')
  const isCalm = Boolean(persona.calm_mode)
  const effectiveEmotionTenths = clampEmotionScaleTenths(
    persona.voice_profile?.emotion_scale_tenths ?? MIN_BOT_EMOTION_SCALE_TENTHS,
    isCalm,
  )

  const update = (patch: Partial<PersonaOverlay>) => {
    const nextCalm = patch.calm_mode !== undefined ? patch.calm_mode : isCalm
    const baseVp = patch.voice_profile !== undefined ? patch.voice_profile : persona.voice_profile
    const nextVp: BotVoiceProfile | null = baseVp
      ? {
          ...baseVp,
          emotion_scale_tenths: clampEmotionScaleTenths(
            baseVp.emotion_scale_tenths ?? MIN_BOT_EMOTION_SCALE_TENTHS,
            nextCalm,
          ),
          tone_hint: nextCalm ? null : (baseVp.tone_hint ?? null),
        }
      : null
    onChange({
      ...persona,
      ...patch,
      calm_mode: nextCalm,
      voice_profile: nextVp,
    })
  }

  const handleEmotionChange = (rawTenths: number) => {
    const clamped = clampEmotionScaleTenths(rawTenths, isCalm)
    const ttsEngine = persona.voice_profile?.tts_engine ?? speechConfig?.tts_engine ?? 'doubao_tts3'
    const baseVp: BotVoiceProfile = persona.voice_profile ?? {
      tts_engine: ttsEngine,
      doubao_resource_id:
        ttsEngine === 'doubao_tts3'
          ? (speechConfig?.doubao_config?.tts_resource_id ?? DEFAULT_DOUBAO_TTS_RESOURCE_ID)
          : null,
      speaker_id:
        ttsEngine === 'doubao_tts3'
          ? (speechConfig?.doubao_config?.default_speaker_id ?? DEFAULT_DOUBAO_SPEAKER_ID)
          : null,
      speech_rate: 0,
      loudness_rate: 0,
      emotion_scale_tenths: clamped,
      tone_hint: null,
    }
    update({ voice_profile: { ...baseVp, emotion_scale_tenths: clamped } })
  }

  return (
    <div
      data-slot="persona-toggle-control"
      data-persona-control-id={idPrefix}
      className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line-soft"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[12.5px] font-medium text-ink">{t('persona.enabledLabel')}</div>
          <div className="text-[11.5px] text-ink-3">{t('persona.enabledDesc')}</div>
        </div>
        <Switch
          disabled={disabled}
          checked={Boolean(persona.enabled)}
          aria-label={t('persona.enabledLabel')}
          data-persona-enabled-switch={idPrefix}
          onCheckedChange={(checked) => update({ enabled: checked })}
        />
      </div>

      {persona.enabled && (
        <>
          <div className="flex items-center justify-between gap-3 border-t border-line-soft/70 pt-2">
            <div className="min-w-0">
              <div className="text-[12.5px] font-medium text-ink">{t('persona.calmModeLabel')}</div>
              <div className="text-[11.5px] text-ink-3">{t('persona.calmModeDesc')}</div>
            </div>
            <Switch
              disabled={disabled}
              checked={isCalm}
              aria-label={t('persona.calmModeLabel')}
              data-persona-calm-switch={idPrefix}
              onCheckedChange={(checked) => update({ calm_mode: checked })}
            />
          </div>

          <div className="flex flex-col gap-1 border-t border-line-soft/70 pt-2">
            <div className="flex items-center justify-between gap-2">
              <label htmlFor={`${idPrefix}-emotion`} className="text-[12px] font-medium text-ink">
                {t('persona.emotionScaleLabel')}
              </label>
              <span
                data-persona-emotion-value={idPrefix}
                className="font-mono text-[11px] text-ink-2 tabular-nums"
              >
                {(effectiveEmotionTenths / 10).toFixed(1)}
              </span>
            </div>
            <input
              id={`${idPrefix}-emotion`}
              type="range"
              min={MIN_BOT_EMOTION_SCALE_TENTHS}
              max={MAX_BOT_EMOTION_SCALE_TENTHS}
              step={1}
              disabled={disabled || isCalm}
              value={effectiveEmotionTenths}
              data-persona-emotion-slider={idPrefix}
              aria-label={t('persona.emotionScaleLabel')}
              onChange={(e) => handleEmotionChange(Number(e.target.value))}
              className="w-full accent-[var(--accent-strong)] disabled:opacity-45"
            />
            {isCalm && (
              <span data-persona-emotion-locked={idPrefix} className="text-[11px] text-ink-3">
                {t('persona.emotionScaleCalmLocked')}
              </span>
            )}
          </div>

          <div className="flex flex-col gap-1">
            <div className="flex items-center justify-between gap-2">
              <label htmlFor={`${idPrefix}-style-md`} className="text-[12px] font-medium text-ink">
                {t('persona.styleLabel')}
              </label>
              <span
                data-persona-byte-count={idPrefix}
                className={['font-mono text-[11px] tabular-nums', validation.ok ? 'text-ink-3' : 'text-red-ink'].join(' ')}
              >
                {validation.byteLength} / {MAX_PERSONA_STYLE_BYTES} B
              </span>
            </div>
            <div className="relative">
              <Textarea
                ref={styleRef}
                id={`${idPrefix}-style-md`}
                data-persona-style-textarea={idPrefix}
                rows={compact ? 2 : 3}
                disabled={disabled}
                value={persona.style_markdown ?? ''}
                onChange={(e) => update({ style_markdown: e.target.value })}
                placeholder={t('persona.stylePlaceholder')}
                className="pb-8 text-[12.5px]"
              />
              <VoiceDictationControl
                id={`persona-style-${idPrefix}`}
                variant="compact-inline"
                value={persona.style_markdown ?? ''}
                onChange={(next) => update({ style_markdown: next })}
                inputRef={styleRef}
                disabled={disabled}
              />
            </div>
            {!validation.ok && (
              <p role="alert" data-persona-validation-error={idPrefix} className="text-[11.5px] text-red-ink">
                {validation.reason === 'too_long'
                  ? t('persona.errorTooLong', { max: MAX_PERSONA_STYLE_BYTES })
                  : validation.reason === 'secret_detected'
                    ? t('persona.errorSecretDetected')
                    : t('persona.errorControlChar')}
              </p>
            )}
          </div>
        </>
      )}

      <p data-slot="persona-honest-notice" className="flex items-start gap-1.5 text-[11.5px] leading-snug text-ink-3">
        <Info className="mt-0.5 size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
        <span>{t('persona.honestNotice')}</span>
      </p>
    </div>
  )
}
