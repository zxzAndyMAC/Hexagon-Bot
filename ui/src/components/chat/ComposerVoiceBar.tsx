// Wave 3.4B D36-6 Native Dual-Track Voice Input Controls for ChatComposer:
// 1) Unconfigured 268px createPortal Popover -> Settings > Voice Input (Esc closes & restores focus)
// 2) macOS TCC Microphone permission guidance card (2px --orange bar, loading button, silent cancel)
// 3) 32px single-row recording strip (6px bg-red pulse + 10-bar RMS meter + tabular-nums timer + Esc/Enter)
// 4) In-place transcribing & AI polish shimmer strip with cancel
// 5) Reversible AI polish floating micro-capsule above Composer (1-click toggle + Cmd+Z + x dismiss)
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Check, Mic, RotateCcw, Settings, ShieldAlert, X } from 'lucide-react'
import type { SessionId, SttEngineId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  acquireDictationControl,
  registerDictationControl,
  releaseDictationControl,
  setDictationControlPhase,
} from '@/stores/dictationMutex'
import { bindingFor, formatBinding, isComposingEvent, isMac, matches } from '@/keymap'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'

const BAR_WEIGHTS = [0.45, 0.72, 0.92, 0.64, 1.0, 0.85, 0.58, 0.96, 0.7, 0.5]
const composerTokens = new Map<string, number>()

function releaseComposerControl(sessionId: SessionId) {
  const ctrlId = `chat-composer-${sessionId}`
  const token = composerTokens.get(ctrlId)
  composerTokens.delete(ctrlId)
  releaseDictationControl(ctrlId, token)
}

const ENGINE_TITLE_KEY: Record<SttEngineId, string> = {
  sense_voice_small_local: 'voice.modelSenseVoiceTitle',
  whisper_large_v3_turbo_local: 'voice.modelWhisperLocalTitle',
  apple_speech_analyzer: 'voice.modelAppleSpeechTitle',
  groq_whisper_turbo: 'voice.modelGroqCloudTitle',
  bailian_asr: 'voice.modelBailianCloudTitle',
  open_ai_transcribe: 'voice.modelOpenAiCloudTitle',
  doubao_asr: 'voice.modelDoubaoCloudTitle',
}

function formatVoiceTimer(elapsedMs: number): string {
  const totalSec = Math.max(0, Math.floor(elapsedMs / 1000))
  const mins = Math.floor(totalSec / 60)
  const secs = totalSec % 60
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`
}

export function ComposerVoiceMicTrigger({
  sessionId,
  onOpenVoiceSettings,
  onFocusComposer,
}: {
  sessionId: SessionId | null
  onOpenVoiceSettings: () => void
  onFocusComposer: () => void
}) {
  const { t } = useTranslation()
  const activeEngine = useAppStore((s) => s.appSettings.voice?.active_engine ?? null)
  const sttModels = useAppStore((s) => s.sttModels)
  const phase = useAppStore((s) => s.voiceCapturePhase)
  const beginVoiceCapture = useAppStore((s) => s.beginVoiceCapture)
  const cancelVoiceCapture = useAppStore((s) => s.cancelVoiceCapture)
  const dismissVoiceOverlay = useAppStore((s) => s.dismissVoiceOverlay)

  const engineLabel = activeEngine
    ? sttModels.find((m) => m.engine_id === activeEngine)?.display_name ??
      (ENGINE_TITLE_KEY[activeEngine] ? t(ENGINE_TITLE_KEY[activeEngine]) : null)
    : null

  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)
  const mountedRef = useRef(true)
  const [popPos, setPopPos] = useState<CSSProperties | null>(null)
  const showUnconfigured = phase === 'unconfigured'

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  useLayoutEffect(() => {
    if (!showUnconfigured) return
    const update = () => setPopPos(computeUpwardPopoverStyle(triggerRef.current, 268))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [showUnconfigured])

  useEffect(() => {
    if (!showUnconfigured) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        dismissVoiceOverlay()
        triggerRef.current?.focus()
      }
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (triggerRef.current?.contains(target) || popRef.current?.contains(target)) return
      dismissVoiceOverlay()
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [showUnconfigured, dismissVoiceOverlay])

  const isActive = phase === 'recording' || phase === 'transcribing'

  const handleClick = () => {
    if (!sessionId) return
    if (phase === 'recording' || phase === 'transcribing') {
      void cancelVoiceCapture()
      releaseComposerControl(sessionId)
      onFocusComposer()
      return
    }
    if (phase === 'unconfigured') {
      dismissVoiceOverlay()
      return
    }
    void (async () => {
      const ctrlId = `chat-composer-${sessionId}`
      const { granted, token, switchedFrom } = await acquireDictationControl(ctrlId)
      if (!granted || !mountedRef.current) return
      composerTokens.set(ctrlId, token)
      if (switchedFrom) {
        useAppStore.getState().pushToast({ tone: 'info', text: t('dictation.switchedControlToast') })
      }
      const started = await beginVoiceCapture(sessionId)
      if (!started || !mountedRef.current) {
        if (started && !mountedRef.current) void useAppStore.getState().cancelVoiceCapture()
        releaseComposerControl(sessionId)
      }
    })()
  }

  const shortcutHint = formatBinding(bindingFor('toggleVoiceDictation'), isMac)

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-voice-mic-btn
        aria-label={t('voice.micAria')}
        aria-pressed={isActive}
        title={
          activeEngine
            ? engineLabel
              ? `${t('voice.micConfiguredTitle', { model: engineLabel })} · ${shortcutHint}`
              : `${t('voice.micAria')} · ${shortcutHint}`
            : `${t('voice.micUnconfiguredTitle')} · ${shortcutHint}`
        }
        disabled={!sessionId}
        onClick={handleClick}
        className={[
          'hx-focus relative inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] transition-colors disabled:cursor-default disabled:opacity-40',
          isActive
            ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
            : 'text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <Mic className="size-3.5" />
        {activeEngine && !isActive && (
          <span aria-hidden="true" className="absolute right-1 bottom-1 size-1.5 rounded-full bg-ink-2" />
        )}
        {phase === 'recording' && (
          <span aria-hidden="true" className="absolute right-1 bottom-1 size-1.5 animate-hx-pulse rounded-full bg-red" />
        )}
      </button>

      {showUnconfigured &&
        popPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={{ ...popPos, width: 268 }}
            role="dialog"
            aria-label={t('voice.unconfiguredTitle')}
            data-slot="voice-unconfigured-popover"
            className="hx-reveal z-[85] rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="truncate text-[12.5px] font-medium text-ink" title={t('voice.unconfiguredTitle')}>
                  {t('voice.unconfiguredTitle')}
                </div>
                <p className="mt-0.5 text-[11.5px] leading-snug text-ink-3">{t('voice.unconfiguredDesc')}</p>
              </div>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => {
                  dismissVoiceOverlay()
                  triggerRef.current?.focus()
                }}
                className="hx-focus shrink-0 cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3" />
              </button>
            </div>
            <div className="mt-2.5 flex justify-end">
              <Button
                size="xs"
                variant="ink"
                data-voice-go-settings-btn
                onClick={() => {
                  dismissVoiceOverlay()
                  onOpenVoiceSettings()
                }}
              >
                <span>{t('voice.goToSettingsCta')}</span>
                <ArrowRight className="size-3" />
              </Button>
            </div>
          </div>,
          document.body,
        )}
    </>
  )
}

export function ComposerVoicePolishCapsule({
  sessionId,
  onAfterToggle,
}: {
  sessionId: SessionId | null
  onAfterToggle: (sel: { selectionStart: number; selectionEnd: number }) => void
}) {
  const { t } = useTranslation()
  const polish = useAppStore((s) => s.voiceReversiblePolish)
  const toggleVoicePolishVersion = useAppStore((s) => s.toggleVoicePolishVersion)
  const dismissVoicePolish = useAppStore((s) => s.dismissVoicePolish)

  if (!sessionId || !polish || polish.sessionId !== sessionId) return null

  return (
    <div
      role="status"
      data-slot="voice-polish-capsule"
      data-voice-polish-mode={polish.showingPolished ? 'polished' : 'raw'}
      className="hx-enter-subtle mx-auto mb-1.5 flex h-[26px] w-fit max-w-full items-center gap-2 rounded-full bg-surface px-2.5 text-[11.5px] text-ink-2 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
      style={{ maxWidth: 'var(--col-w)' }}
    >
      <span className="size-1.5 shrink-0 rounded-full bg-ink-2" aria-hidden="true" />
      <span className="min-w-0 truncate text-ink" title={polish.showingPolished ? t('voice.polishAppliedLabel') : t('voice.polishRawLabel')}>
        {polish.showingPolished ? t('voice.polishAppliedLabel') : t('voice.polishRawLabel')}
      </span>
      <button
        type="button"
        data-voice-polish-toggle
        onClick={() => {
          const sel = toggleVoicePolishVersion(sessionId)
          if (sel) onAfterToggle(sel)
        }}
        className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-full px-1.5 py-0.5 text-[11px] font-medium text-accent-ink hover:bg-hover"
      >
        <RotateCcw className="size-2.5" />
        <span>{polish.showingPolished ? t('voice.useRawTranscript') : t('voice.restorePolished')}</span>
      </button>
      <button
        type="button"
        data-voice-polish-dismiss
        aria-label={t('common.close')}
        onClick={dismissVoicePolish}
        className="hx-focus shrink-0 cursor-pointer rounded-full p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
      >
        <X className="size-3" />
      </button>
    </div>
  )
}

export function ComposerVoiceBar({
  sessionId,
  textareaRef,
  savedSelRef,
  onInsertApplied,
}: {
  sessionId: SessionId | null
  textareaRef: RefObject<HTMLTextAreaElement | null>
  savedSelRef: RefObject<{ start: number; end: number } | null>
  onInsertApplied: (sel: { selectionStart: number; selectionEnd: number }) => void
}) {
  const { t } = useTranslation()
  const phase = useAppStore((s) => s.voiceCapturePhase)
  const rms = useAppStore((s) => s.voiceRms)
  const rmsHistory = useAppStore((s) => s.voiceRmsHistory)
  const elapsedMs = useAppStore((s) => s.voiceElapsedMs)
  const permissionRequesting = useAppStore((s) => s.voicePermissionRequesting)
  const requestVoiceMicPermission = useAppStore((s) => s.requestVoiceMicPermission)
  const openVoiceMicSystemSettings = useAppStore((s) => s.openVoiceMicSystemSettings)
  const finishVoiceCapture = useAppStore((s) => s.finishVoiceCapture)
  const cancelVoiceCapture = useAppStore((s) => s.cancelVoiceCapture)
  const dismissVoiceOverlay = useAppStore((s) => s.dismissVoiceOverlay)

  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const handleFinish = async () => {
    if (!sessionId) return
    const ctrlId = `chat-composer-${sessionId}`
    const token = composerTokens.get(ctrlId)
    setDictationControlPhase(ctrlId, 'transcribing', token)
    const el = textareaRef.current
    const cursor = el
      ? { start: el.selectionStart ?? el.value.length, end: el.selectionEnd ?? el.value.length }
      : savedSelRef.current
    const outcome = await finishVoiceCapture(sessionId, cursor)
    releaseComposerControl(sessionId)
    if (outcome) {
      onInsertApplied({
        selectionStart: outcome.selectionStart,
        selectionEnd: outcome.selectionEnd,
      })
    }
  }

  const handleFinishRef = useRef<() => Promise<void>>(handleFinish)
  const cancelVoiceCaptureRef = useRef(cancelVoiceCapture)
  useEffect(() => {
    handleFinishRef.current = handleFinish
    cancelVoiceCaptureRef.current = cancelVoiceCapture
  })

  useEffect(() => {
    if (!sessionId) return
    const ctrlId = `chat-composer-${sessionId}`
    const unregister = registerDictationControl(ctrlId, {
      commitAndRelease: () => handleFinishRef.current(),
      abortAndRelease: async () => {
        await cancelVoiceCaptureRef.current()
        composerTokens.delete(ctrlId)
      },
    })
    return () => {
      composerTokens.delete(ctrlId)
      unregister()
    }
  }, [sessionId])

  const prevPhaseRef = useRef(phase)
  useEffect(() => {
    const prev = prevPhaseRef.current
    prevPhaseRef.current = phase
    if (!sessionId) return
    if (
      phase !== 'recording' &&
      phase !== 'transcribing' &&
      (prev === 'recording' || prev === 'transcribing' || phase !== 'idle')
    ) {
      releaseComposerControl(sessionId)
    }
  }, [sessionId, phase])

  useEffect(() => {
    if (!sessionId) return
    const onShortcut = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isComposingEvent(e)) return
      if (textareaRef.current && document.activeElement === textareaRef.current && matches(e, bindingFor('toggleVoiceDictation'), isMac)) {
        e.preventDefault()
        e.stopPropagation()
        const curPhase = useAppStore.getState().voiceCapturePhase
        if (curPhase === 'recording') {
          void handleFinishRef.current()
        } else if (curPhase === 'transcribing') {
          void cancelVoiceCaptureRef.current()
          releaseComposerControl(sessionId)
        } else {
          void (async () => {
            const ctrlId = `chat-composer-${sessionId}`
            const { granted, token, switchedFrom } = await acquireDictationControl(ctrlId)
            if (!granted || !mountedRef.current) return
            composerTokens.set(ctrlId, token)
            if (switchedFrom) {
              useAppStore.getState().pushToast({ tone: 'info', text: t('dictation.switchedControlToast') })
            }
            const started = await useAppStore.getState().beginVoiceCapture(sessionId)
            if (!started || !mountedRef.current) {
              if (started && !mountedRef.current) void useAppStore.getState().cancelVoiceCapture()
              releaseComposerControl(sessionId)
            }
          })()
        }
      }
    }
    window.addEventListener('keydown', onShortcut, true)
    return () => window.removeEventListener('keydown', onShortcut, true)
  }, [sessionId, textareaRef, t])

  useEffect(() => {
    if (phase !== 'recording' && phase !== 'transcribing') return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return
      if (typeof document !== 'undefined' && document.querySelector('[role="dialog"], [role="alertdialog"]')) {
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        void cancelVoiceCaptureRef.current()
        if (sessionId) releaseComposerControl(sessionId)
        textareaRef.current?.focus()
        return
      }
      if (
        phase === 'recording' &&
        e.key === 'Enter' &&
        !isComposingEvent(e) &&
        !e.shiftKey &&
        !e.metaKey &&
        !e.ctrlKey &&
        !e.altKey
      ) {
        const interactiveTarget =
          (e.target instanceof Element ? e.target : null) ??
          (typeof document !== 'undefined' && document.activeElement instanceof Element ? document.activeElement : null)
        if (interactiveTarget?.closest('button, a, input, select, [role="button"], [role="menuitem"]')) {
          return
        }
        e.preventDefault()
        e.stopPropagation()
        void handleFinishRef.current()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [phase, sessionId, textareaRef])

  if (!sessionId) return null

  if (phase === 'permission_needed') {
    return (
      <div
        role="status"
        data-slot="voice-permission-card"
        className="hx-enter-subtle flex min-h-8 items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
      >
        <div className="flex min-w-0 items-center gap-1.5">
          <ShieldAlert className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
          <span className="min-w-0 truncate text-ink" title={t('voice.permissionNeededText')}>
            {t('voice.permissionNeededText')}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant="ink"
            loading={permissionRequesting}
            data-voice-request-permission-btn
            onClick={() => void requestVoiceMicPermission(sessionId)}
          >
            {t('voice.requestPermissionBtn')}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            data-voice-open-sys-settings-btn
            onClick={() => void openVoiceMicSystemSettings()}
          >
            <Settings className="size-3" />
            <span>{t('voice.openSystemSettingsBtn')}</span>
          </Button>
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={dismissVoiceOverlay}
            className="hx-focus cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3" />
          </button>
        </div>
      </div>
    )
  }

  if (phase === 'recording') {
    const normalizedRms = Math.min(1, Math.max(0.14, rms / 180))
    return (
      <div
        role="region"
        aria-label={t('voice.recordingAria')}
        data-slot="composer-voice-bar"
        data-voice-phase="recording"
        className="hx-enter-subtle flex h-8 items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 ring-1 ring-line-soft"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span aria-hidden="true" className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-red" />
          <div className="flex h-4 items-center gap-[3px]" data-slot="voice-rms-bars" aria-hidden="true">
            {BAR_WEIGHTS.map((weight, idx) => {
              const sample = rmsHistory[idx] != null ? Math.min(1, Math.max(0.16, rmsHistory[idx] / 180)) : normalizedRms
              const px = Math.round(4 + sample * weight * 12)
              return (
                <span
                  key={idx}
                  className="hx-voice-bar w-[2px] rounded-full bg-ink/75"
                  style={{
                    height: `${px}px`,
                    animationDelay: `${idx * 65}ms`,
                  }}
                />
              )
            })}
          </div>
          <span
            data-voice-elapsed
            className="shrink-0 font-mono text-[11.5px] font-medium text-ink-2 tabular-nums"
          >
            {formatVoiceTimer(elapsedMs)}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant="ghost"
            data-voice-cancel-btn
            onClick={() => {
              void cancelVoiceCapture()
              releaseComposerControl(sessionId)
              textareaRef.current?.focus()
            }}
          >
            {t('voice.cancelRecording')}
          </Button>
          <Button
            size="xs"
            variant="ink"
            data-voice-finish-btn
            onClick={() => void handleFinish()}
          >
            <Check className="size-3" />
            <span>{t('voice.finishRecording')}</span>
          </Button>
        </div>
      </div>
    )
  }

  if (phase === 'transcribing') {
    return (
      <div
        role="status"
        aria-live="polite"
        data-slot="composer-voice-bar"
        data-voice-phase="transcribing"
        className="hx-enter-subtle flex h-8 items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 ring-1 ring-line-soft"
      >
        <div className="flex min-w-0 items-center gap-2">
          <Spinner size={12} />
          <span className="hx-thinking-shimmer min-w-0 truncate text-[12px] font-medium" title={t('voice.transcribingStatus')}>
            {t('voice.transcribingStatus')}
          </span>
        </div>
        <Button
          size="xs"
          variant="ghost"
          data-voice-cancel-btn
          onClick={() => {
            void cancelVoiceCapture()
            releaseComposerControl(sessionId)
            textareaRef.current?.focus()
          }}
        >
          {t('common.cancel')}
        </Button>
      </div>
    )
  }

  return null
}
