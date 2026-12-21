// Wave 3.5 VoiceInterviewBar (<= 260L).
// Strictly driven by `< 256 B` metadata (`hex://voice-tts-state` / `TtsStateChanged`, 0 B PCM).
// Handles Space (ONLY when unfocused & non-IME) and button Barge-in (`hex_voice_barge_in_interrupt` +
// `CancelVoiceSynthesis`), unconfigured voice Popover, Apple local fallback indicator, and smooth
// typing-only fallback on voice runtime errors preserving 100% of draft/transcript.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Headphones, Settings, Square, Volume2, VolumeX, X } from 'lucide-react'
import type { SpeechCredentialProvider } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { diagnosticHintKey } from '@/lib/hiringHelpers'
import { isComposingEvent, isEditableTarget } from '@/keymap'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'
import { Button } from '@/components/ui/button'

const TTS_BAR_DELAYS = [0, 120, 240, 80, 180]

export interface VoiceInterviewBarProps {
  speakReply: boolean
  onToggleSpeakReply: (next: boolean) => void
  onFocusComposer: () => void
}

export function VoiceInterviewBar({
  speakReply,
  onToggleSpeakReply,
  onFocusComposer,
}: VoiceInterviewBarProps) {
  const { t } = useTranslation()
  const ttsState = useAppStore((s) => s.hiringTtsState)
  const speechConfig = useAppStore((s) => s.speechConfig)
  const triggerHiringBargeIn = useAppStore((s) => s.triggerHiringBargeIn)
  const clearHiringTtsError = useAppStore((s) => s.clearHiringTtsError)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const openSystemPermissionSettings = useAppStore((s) => s.openSystemPermissionSettings)

  const [guideOpen, setGuideOpen] = useState(false)
  const [guidePos, setGuidePos] = useState<CSSProperties | null>(null)
  const toggleBtnRef = useRef<HTMLButtonElement | null>(null)
  const guideRef = useRef<HTMLDivElement | null>(null)

  const ttsEngine = speechConfig?.tts_engine ?? null
  const hasStoredKey = (provider: SpeechCredentialProvider) =>
    Boolean(
      speechConfig?.stt_provider_key_states?.some(
        (e) => e.provider === provider && e.key_state.kind === 'stored',
      ),
    )
  // Accurately evaluate readiness for the selected TTS engine ONLY (never conflate STT or fallback flag).
  const voiceOutputReady =
    ttsEngine === 'apple_speech_synthesizer'
      ? true
      : ttsEngine === 'doubao_tts3'
        ? hasStoredKey('doubao_speech')
        : ttsEngine === 'open_ai_tts'
          ? hasStoredKey('open_ai_speech')
          : ttsEngine === 'eleven_labs'
            ? hasStoredKey('eleven_labs')
            : false
  const allowLocalFallback = Boolean(speechConfig?.allow_local_tts_fallback)
  const isSpeaking = ttsState.speaking || ttsState.phase === 'playing' || ttsState.phase === 'synthesizing'

  // Global Space Barge-in (ONLY when focus is NOT in an input/textarea/select/button/dialog and non-IME)
  useEffect(() => {
    if (!isSpeaking) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isComposingEvent(e)) return
      if (e.code !== 'Space' && e.key !== ' ') return
      if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return
      const target = e.target
      if (isEditableTarget(target)) return
      if (target instanceof Element && target.closest('button, a, [role="button"], [role="dialog"], [role="alertdialog"]')) return
      if (document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]')) return
      e.preventDefault()
      e.stopPropagation()
      void triggerHiringBargeIn()
      onFocusComposer()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [isSpeaking, triggerHiringBargeIn, onFocusComposer])

  useLayoutEffect(() => {
    if (!guideOpen) return
    const update = () => setGuidePos(computeUpwardPopoverStyle(toggleBtnRef.current, 280))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [guideOpen])

  useEffect(() => {
    if (!guideOpen) return
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (toggleBtnRef.current?.contains(target) || guideRef.current?.contains(target)) return
      setGuideOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setGuideOpen(false); toggleBtnRef.current?.focus() }
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => { document.removeEventListener('mousedown', onDown); window.removeEventListener('keydown', onKey) }
  }, [guideOpen])

  const handleToggleMode = () => {
    if (!voiceOutputReady && !speakReply) {
      setGuideOpen((v) => !v)
      return
    }
    setGuideOpen(false)
    onToggleSpeakReply(!speakReply)
  }

  return (
    <div data-slot="voice-interview-bar" className="flex flex-col gap-1.5">
      {/* Live TTS playback & Barge-in strip (<256 B metadata driven) */}
      {isSpeaking && (
        <div
          role="status"
          data-slot="voice-tts-playing-strip"
          data-tts-phase={ttsState.phase}
          className="flex h-8 items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 ring-1 ring-line-soft"
        >
          <div className="flex min-w-0 items-center gap-2">
            <Volume2 className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
            <div className="flex h-3.5 items-center gap-[3px]" aria-hidden="true">
              {TTS_BAR_DELAYS.map((delay, idx) => (
                <span
                  key={idx}
                  className="hx-voice-bar h-3 w-[2px] rounded-full bg-ink/75"
                  style={{ animationDelay: `${delay}ms` }}
                />
              ))}
            </div>
            <span className="min-w-0 truncate text-[11.5px] text-ink-2">
              {ttsState.phase === 'fallback_local'
                ? t('hiring.ttsFallbackLocalStatus')
                : ttsState.phase === 'synthesizing'
                  ? t('hiring.ttsSynthesizingStatus')
                  : t('hiring.ttsPlayingHint')}
            </span>
          </div>
          <Button
            size="xs"
            variant="default"
            data-hiring-barge-in-btn
            onClick={() => {
              void triggerHiringBargeIn()
              onFocusComposer()
            }}
          >
            <Square className="size-2.5 fill-current" />
            <span>{t('hiring.bargeInBtn')}</span>
          </Button>
        </div>
      )}

      {/* Calm runtime voice error fallback banner — preserves 100% draft & falls back to typing */}
      {ttsState.phase === 'error' && (
        <div
          role="status"
          data-slot="voice-tts-error-banner"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
        >
          <span className="min-w-0 flex-1 truncate">
            {ttsState.diagnosticCode
              ? t(diagnosticHintKey(ttsState.diagnosticCode))
              : ttsState.message || t('hiring.voiceRuntimeFallback')}
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            {ttsState.diagnosticCode === 'audio_device_unavailable' && (
              <Button size="xs" variant="ghost" onClick={() => void openSystemPermissionSettings('microphone')}>
                <Settings className="size-3" />
                <span>{t('voice.openSystemSettingsBtn')}</span>
              </Button>
            )}
            <Button
              size="xs"
              variant="ghost"
              data-tts-error-settings-btn
              onClick={() => {
                clearHiringTtsError()
                openSettingsOnTab('voice')
              }}
            >
              {t('voice.goToSettingsCta')}
            </Button>
            <button
              type="button"
              aria-label={t('common.close')}
              onClick={() => {
                clearHiringTtsError()
                onFocusComposer()
              }}
              className="hx-focus cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
            >
              <X className="size-3" />
            </button>
          </div>
        </div>
      )}

      {/* Voice reply mode toggle chip */}
      <div className="flex items-center gap-1.5">
        <button
          ref={toggleBtnRef}
          type="button"
          data-hiring-voice-reply-toggle
          aria-pressed={speakReply}
          onClick={handleToggleMode}
          className={[
            'hx-focus inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-[var(--r-sm)] px-2 text-[11.5px] transition-colors',
            speakReply
              ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
              : voiceOutputReady
                ? 'text-ink-2 hover:bg-hover hover:text-ink'
                : 'text-ink-3 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          {speakReply ? <Headphones className="size-3.5" /> : <VolumeX className="size-3.5" />}
          <span className="truncate">
            {speakReply ? t('hiring.voiceModeOn') : t('hiring.voiceModeTypingOnly')}
          </span>
        </button>
      </div>

      {/* Unconfigured voice calm 1-line Popover */}
      {guideOpen && guidePos && typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={guideRef}
            style={{ ...guidePos, width: 280 }}
            role="dialog"
            aria-label={t('hiring.voiceUnconfiguredTitle')}
            data-slot="hiring-voice-unconfigured-popover"
            className="hx-reveal z-[90] rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="truncate text-[12.5px] font-medium text-ink">
                  {t('hiring.voiceUnconfiguredTitle')}
                </div>
                <p className="mt-0.5 text-[11.5px] leading-snug text-ink-3">
                  {t('hiring.voiceUnconfiguredDesc')}
                </p>
              </div>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => { setGuideOpen(false); toggleBtnRef.current?.focus() }}
                className="hx-focus shrink-0 cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3" />
              </button>
            </div>
            <div className="mt-2.5 flex flex-wrap items-center justify-end gap-1.5">
              {allowLocalFallback && (
                <Button
                  size="xs"
                  variant="ghost"
                  data-hiring-voice-use-local-fallback
                  onClick={() => {
                    setGuideOpen(false)
                    onToggleSpeakReply(true)
                  }}
                >
                  {t('hiring.voiceUseLocalFallbackBtn')}
                </Button>
              )}
              <Button
                size="xs"
                variant="ink"
                data-hiring-voice-goto-settings
                onClick={() => { setGuideOpen(false); openSettingsOnTab('voice') }}
              >
                <span>{t('voice.goToSettingsCta')}</span>
                <ArrowRight className="size-3" />
              </Button>
            </div>
          </div>,
          document.body,
        )}
    </div>
  )
}
