// Subviews for <VoiceDictationControl /> (keeps both files <= 360L).
import { useEffect, useLayoutEffect, useState, type CSSProperties, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowRight, Check, Mic, RotateCcw, Settings, ShieldAlert, X } from 'lucide-react'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'

export function DictationMicButton({
  triggerRef,
  id,
  variant,
  phase,
  activeEngine,
  disabled,
  shortcutLabel,
  onClick,
}: {
  triggerRef: RefObject<HTMLButtonElement | null>
  id: string
  variant: 'inline-bar' | 'compact-inline'
  phase: 'idle' | 'recording' | 'transcribing'
  activeEngine: string | null
  disabled: boolean
  shortcutLabel: string
  onClick: () => void
}) {
  const { t } = useTranslation()
  const activeCls =
    phase !== 'idle'
      ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
      : activeEngine
        ? 'text-ink-2 hover:bg-hover hover:text-ink'
        : 'text-ink-3 hover:bg-hover hover:text-ink'
  const sizeCls =
    variant === 'compact-inline'
      ? 'size-6 rounded-[var(--r-xs)]'
      : 'relative size-7 shrink-0 rounded-[var(--r-sm)]'
  return (
    <button
      ref={triggerRef}
      type="button"
      disabled={disabled}
      data-dictation-trigger={id}
      aria-label={t('dictation.micAria')}
      aria-pressed={phase !== 'idle'}
      title={`${t('dictation.micShort')} · ${shortcutLabel}`}
      onClick={onClick}
      className={`hx-focus inline-flex cursor-pointer items-center justify-center transition-colors disabled:opacity-40 ${sizeCls} ${activeCls}`}
    >
      <Mic className="size-3.5" />
      {variant === 'inline-bar' && phase === 'recording' && (
        <span aria-hidden="true" className="absolute right-1 bottom-1 size-1.5 animate-hx-pulse rounded-full bg-red" />
      )}
    </button>
  )
}

const BAR_WEIGHTS_10 = [0.45, 0.72, 0.92, 0.64, 1.0, 0.85, 0.58, 0.96, 0.7, 0.5]
const BAR_WEIGHTS_6 = [0.55, 0.88, 1.0, 0.72, 0.92, 0.6]

function formatTimer(elapsedMs: number): string {
  const secs = Math.max(0, Math.floor(elapsedMs / 1000))
  return `${String(Math.floor(secs / 60)).padStart(2, '0')}:${String(secs % 60).padStart(2, '0')}`
}

export function DictationGuidePopover({
  open,
  triggerRef,
  popRef,
  onClose,
  onOpenSettings,
}: {
  open: boolean
  triggerRef: RefObject<HTMLButtonElement | null>
  popRef: RefObject<HTMLDivElement | null>
  onClose: () => void
  onOpenSettings: () => void
}) {
  const { t } = useTranslation()
  const [pos, setPos] = useState<CSSProperties | null>(null)

  useLayoutEffect(() => {
    if (!open) return
    const update = () => setPos(computeUpwardPopoverStyle(triggerRef.current, 268))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open, triggerRef])

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (triggerRef.current?.contains(target) || popRef.current?.contains(target)) return
      onClose()
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onClose() }
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => { document.removeEventListener('mousedown', onDown); window.removeEventListener('keydown', onKey) }
  }, [open, onClose, popRef, triggerRef])

  if (!open || !pos || typeof document === 'undefined') return null
  return createPortal(
    <div
      ref={popRef}
      style={{ ...pos, width: 268 }}
      role="dialog"
      aria-label={t('voice.unconfiguredTitle')}
      data-slot="dictation-unconfigured-popover"
      className="hx-reveal z-[90] rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="truncate text-[12.5px] font-medium text-ink">{t('voice.unconfiguredTitle')}</div>
          <p className="mt-0.5 text-[11.5px] leading-snug text-ink-3">{t('dictation.unconfiguredHint')}</p>
        </div>
        <button
          type="button"
          aria-label={t('common.close')}
          onClick={onClose}
          className="hx-focus shrink-0 cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
        >
          <X className="size-3" />
        </button>
      </div>
      <div className="mt-2.5 flex justify-end">
        <Button size="xs" variant="ink" data-dictation-goto-settings onClick={onOpenSettings}>
          <span>{t('voice.goToSettingsCta')}</span>
          <ArrowRight className="size-3" />
        </Button>
      </div>
    </div>,
    document.body,
  )
}

export function DictationPolishPill({
  id,
  showingPolished,
  onToggle,
  onDismiss,
}: {
  id: string
  showingPolished: boolean
  onToggle: () => void
  onDismiss: () => void
}) {
  const { t } = useTranslation()
  return (
    <div
      role="status"
      data-slot="dictation-polish-pill"
      data-dictation-id={id}
      className="inline-flex h-6 max-w-full items-center gap-1.5 rounded-full bg-surface px-2 text-[11px] text-ink-2 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
    >
      <span className="truncate text-ink">
        {showingPolished ? t('dictation.polishedLabel') : t('dictation.rawLabel')}
      </span>
      <button
        type="button"
        data-dictation-polish-toggle={id}
        onClick={onToggle}
        className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-0.5 font-medium text-accent-ink hover:underline"
      >
        <RotateCcw className="size-2.5" />
        <span>{showingPolished ? t('dictation.useRawShort') : t('dictation.usePolishedShort')}</span>
      </button>
      <button
        type="button"
        aria-label={t('common.close')}
        onClick={onDismiss}
        className="hx-focus cursor-pointer text-ink-3 hover:text-ink"
      >
        <X className="size-2.5" />
      </button>
    </div>
  )
}

export function DictationActiveBar({
  id,
  variant,
  phase,
  rms,
  rmsHistory,
  elapsedMs,
  onAbort,
  onCommit,
}: {
  id: string
  variant: 'inline-bar' | 'compact-inline'
  phase: 'recording' | 'transcribing'
  rms: number
  rmsHistory: number[]
  elapsedMs: number
  onAbort: () => void
  onCommit: () => void
}) {
  const { t } = useTranslation()
  const weights = variant === 'inline-bar' ? BAR_WEIGHTS_10 : BAR_WEIGHTS_6
  const boxCls = variant === 'inline-bar' ? 'h-8 rounded-[var(--r-sm)] px-2.5' : 'h-7 rounded-[var(--r-xs)] px-2'

  if (phase === 'transcribing') {
    return (
      <div
        role="status"
        data-slot="dictation-transcribing-bar"
        data-dictation-id={id}
        className={`flex items-center justify-between gap-2 bg-inset ring-1 ring-line-soft ${boxCls}`}
      >
        <div className="flex min-w-0 items-center gap-1.5">
          <Spinner size={12} />
          <span className="hx-thinking-shimmer truncate text-[11.5px] font-medium">{t('voice.transcribingStatus')}</span>
        </div>
        <button
          type="button"
          data-dictation-cancel={id}
          aria-label={t('common.cancel')}
          onClick={onAbort}
          className="hx-focus cursor-pointer text-ink-3 hover:text-ink"
        >
          <X className="size-3" />
        </button>
      </div>
    )
  }

  return (
    <div
      role="region"
      aria-label={t('voice.recordingAria')}
      data-slot="dictation-recording-bar"
      data-dictation-id={id}
      className={`flex items-center justify-between gap-2 bg-inset ring-1 ring-line-soft ${boxCls}`}
    >
      <div className="flex min-w-0 items-center gap-1.5">
        <span aria-hidden="true" className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-red" />
        <div className="flex h-3.5 items-center gap-[2px]" aria-hidden="true">
          {weights.map((w, idx) => {
            const sample =
              rmsHistory[idx] != null
                ? Math.min(1, Math.max(0.18, rmsHistory[idx] / 180))
                : Math.min(1, Math.max(0.18, rms / 180))
            return (
              <span
                key={idx}
                className="hx-voice-bar w-[2px] rounded-full bg-ink/75"
                style={{ height: `${Math.round(3 + sample * w * 10)}px`, animationDelay: `${idx * 70}ms` }}
              />
            )
          })}
        </div>
        <span className="font-mono text-[11px] text-ink-2 tabular-nums">{formatTimer(elapsedMs)}</span>
      </div>
      <div className="flex shrink-0 items-center gap-1">
        <button
          type="button"
          data-dictation-cancel={id}
          aria-label={t('common.cancel')}
          onClick={onAbort}
          className="hx-focus inline-flex size-5 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
        >
          <X className="size-3" />
        </button>
        <button
          type="button"
          data-dictation-finish={id}
          aria-label={t('voice.finishRecording')}
          onClick={onCommit}
          className="hx-focus inline-flex size-5 cursor-pointer items-center justify-center rounded bg-ink text-page hover:opacity-90"
        >
          <Check className="size-3" />
        </button>
      </div>
    </div>
  )
}

export function DictationStatusNotice({
  tccNeeded,
  tccRequesting,
  runtimeNotice,
  onRequestTcc,
  onOpenSysSettings,
  onRetry,
  onDismissNotice,
}: {
  tccNeeded: boolean
  tccRequesting: boolean
  runtimeNotice: string | null
  onRequestTcc: () => void
  onOpenSysSettings: () => void
  onRetry: () => void
  onDismissNotice: () => void
}) {
  const { t } = useTranslation()
  if (tccNeeded) {
    return (
      <div
        role="status"
        data-slot="dictation-tcc-bar"
        className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] border-l-2 border-l-[var(--orange)] bg-inset px-2 py-1 text-[11px] text-ink-2 ring-1 ring-line-soft"
      >
        <span className="inline-flex min-w-0 items-center gap-1 truncate">
          <ShieldAlert className="size-3 shrink-0 text-orange-ink" />
          <span className="truncate">{t('voice.permissionNeededText')}</span>
        </span>
        <span className="flex shrink-0 items-center gap-1">
          <Button size="xs" variant="ink" loading={tccRequesting} onClick={onRequestTcc}>
            {t('voice.requestPermissionBtn')}
          </Button>
          <Button size="xs" variant="ghost" onClick={onOpenSysSettings}>
            <Settings className="size-3" />
          </Button>
        </span>
      </div>
    )
  }
  if (!runtimeNotice) return null
  return (
    <div
      role="status"
      data-slot="dictation-runtime-notice"
      className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] border-l-2 border-l-[var(--orange)] bg-inset px-2 py-1 text-[11px] text-ink-2"
    >
      <span className="min-w-0 truncate">{runtimeNotice}</span>
      <span className="flex shrink-0 items-center gap-1">
        <button type="button" onClick={onRetry} className="hx-focus cursor-pointer font-medium text-accent-ink hover:underline">
          {t('common.retry')}
        </button>
        <button type="button" aria-label={t('common.close')} onClick={onDismissNotice} className="hx-focus cursor-pointer text-ink-3 hover:text-ink">
          <X className="size-3" />
        </button>
      </span>
    </div>
  )
}
