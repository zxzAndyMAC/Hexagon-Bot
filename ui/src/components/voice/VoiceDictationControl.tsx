// Wave 3.5 Site-Wide <VoiceDictationControl /> Primitive (D51-DICTATION §5, <= 390L).
// Dual variants (`inline-bar` / `compact-inline`), shared per-id runtime state across split
// `slot="bar"` + `slot="trigger"` mounts, global single-active-mic mutex, cursor-preserving
// insertion, reversible 24px AI-polish pill + Cmd+Z undo, Opt+Shift+V shortcut, and 0 B unmount release.
import { useCallback, useEffect, useRef, useState, type RefObject } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from '@/store'
import {
  acquireDictationControl,
  clearDictationControlState,
  getDictationControlState,
  getDictationOwner,
  registerDictationControl,
  releaseDictationControl,
  setDictationControlPhase,
  updateDictationControlState,
  useDictationControlState,
  useDictationMutex,
  type DictationMutexOwner,
} from '@/stores/dictationMutex'
import { bindingFor, formatBinding, isComposingEvent, isMac, matches } from '@/keymap'
import { normalizeProtocolError } from '@/transport'
import {
  DictationActiveBar,
  DictationGuidePopover,
  DictationMicButton,
  DictationPolishPill,
  DictationStatusNotice,
} from './VoiceDictationOverlays'

export interface VoiceDictationControlProps {
  id: string
  variant: 'inline-bar' | 'compact-inline'
  slot?: 'both' | 'bar' | 'trigger'
  value: string
  onChange: (next: string) => void
  inputRef: RefObject<HTMLTextAreaElement | HTMLInputElement | null>
  disabled?: boolean
  interviewFullDuplex?: boolean
  className?: string
}

export function VoiceDictationControl({
  id,
  variant,
  slot = 'both',
  value,
  onChange,
  inputRef,
  disabled = false,
  interviewFullDuplex = false,
  className = '',
}: VoiceDictationControlProps) {
  const { t } = useTranslation()
  const activeEngine = useAppStore((s) => s.appSettings.voice?.active_engine ?? null)
  const languageHint = useAppStore((s) => s.appSettings.voice?.language_hint ?? 'auto')
  const aiPolishEnabled = useAppStore((s) => s.appSettings.voice?.ai_polish_enabled ?? true)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const pushToast = useAppStore((s) => s.pushToast)
  const requestSystemPermission = useAppStore((s) => s.requestSystemPermission)
  const openSystemPermissionSettings = useAppStore((s) => s.openSystemPermissionSettings)

  const mutex = useDictationMutex()
  const ctrlState = useDictationControlState(id)

  const isController = variant === 'compact-inline' || slot === 'both' || slot === 'trigger'
  const showTrigger = variant === 'compact-inline' || slot === 'both' || slot === 'trigger'
  const showBar = variant === 'compact-inline' || slot === 'both' || slot === 'bar'
  const isOwner = mutex.activeControlId === id
  const phase = isOwner ? mutex.phase : 'idle'

  const [guideOpen, setGuideOpen] = useState(false)

  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const guidePopRef = useRef<HTMLDivElement | null>(null)
  const levelUnlistenRef = useRef<(() => void) | null>(null)
  const opGenRef = useRef(0)
  const mountedRef = useRef(true)
  const activeTokenRef = useRef<number | undefined>(undefined)
  const caretRef = useRef<{ start: number; end: number }>({ start: 0, end: 0 })
  const latestValueRef = useRef(value)
  const latestOnChangeRef = useRef(onChange)
  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])
  useEffect(() => {
    latestValueRef.current = value
    latestOnChangeRef.current = onChange
  }, [value, onChange])

  const detachLevel = useCallback(() => {
    if (!levelUnlistenRef.current) return
    const fn = levelUnlistenRef.current
    levelUnlistenRef.current = null
    try { fn() } catch { /* ignore */ }
  }, [])

  const captureCaret = useCallback(() => {
    const el = inputRef.current
    const cur = latestValueRef.current
    if (el && typeof el.selectionStart === 'number' && typeof el.selectionEnd === 'number') {
      caretRef.current = { start: el.selectionStart, end: el.selectionEnd }
    } else {
      caretRef.current = { start: cur.length, end: cur.length }
    }
  }, [inputRef])

  const insertAtCaret = useCallback(
    (rawText: string, polishedText: string | null | undefined, usedPolish: boolean) => {
      const inserted = usedPolish && polishedText ? polishedText : rawText
      const cur = latestValueRef.current
      const start = Math.max(0, Math.min(caretRef.current.start, cur.length))
      const end = Math.max(start, Math.min(caretRef.current.end, cur.length))
      const nextValue = `${cur.slice(0, start)}${inserted}${cur.slice(end)}`
      const insertEnd = start + inserted.length
      latestValueRef.current = nextValue
      latestOnChangeRef.current(nextValue)
      caretRef.current = { start: insertEnd, end: insertEnd }

      updateDictationControlState(id, {
        polish:
          usedPolish && polishedText && polishedText !== rawText
            ? { rawText, polishedText, showingPolished: true, insertStart: start, insertEnd }
            : null,
      })

      if (typeof window !== 'undefined') {
        window.requestAnimationFrame(() => {
          const el = inputRef.current
          if (el) {
            el.focus()
            try { el.setSelectionRange(insertEnd, insertEnd) } catch { /* ignore */ }
          }
        })
      }
    },
    [id, inputRef],
  )

  const commitRecording = useCallback(async () => {
    const client = useAppStore.getState().client
    const voiceCfg = useAppStore.getState().appSettings.voice
    const engineId = voiceCfg?.active_engine ?? null
    const token = activeTokenRef.current
    detachLevel()
    if (!engineId || !client.stopAndTranscribeVoice) {
      activeTokenRef.current = undefined
      releaseDictationControl(id, token)
      return
    }
    const gen = opGenRef.current
    setDictationControlPhase(id, 'transcribing', token)
    try {
      const res = await client.stopAndTranscribeVoice({
        sessionId: useAppStore.getState().activeSessionId,
        workspaceScopeId: null,
        engineId,
        languageHint: voiceCfg?.language_hint ?? languageHint,
        aiPolish: voiceCfg?.ai_polish_enabled ?? aiPolishEnabled,
      })
      if (opGenRef.current !== gen || useAppStore.getState().client !== client) return
      insertAtCaret(res.raw_text, res.polished_text, Boolean(res.used_polish))
      updateDictationControlState(id, { runtimeNotice: null })
    } catch (err) {
      if (opGenRef.current !== gen) return
      const pe = normalizeProtocolError(err)
      if (pe.code !== 'user_cancelled') {
        updateDictationControlState(id, { runtimeNotice: pe.message || t('dictation.runtimeInterrupted') })
      }
    } finally {
      if (opGenRef.current === gen) {
        if (activeTokenRef.current === token) activeTokenRef.current = undefined
        updateDictationControlState(id, { rms: 0, rmsHistory: [], elapsedMs: 0 })
        releaseDictationControl(id, token)
      }
    }
  }, [aiPolishEnabled, detachLevel, id, insertAtCaret, languageHint, t])

  const abortRecording = useCallback(async () => {
    const token = activeTokenRef.current
    activeTokenRef.current = undefined
    opGenRef.current += 1
    detachLevel()
    updateDictationControlState(id, { rms: 0, rmsHistory: [], elapsedMs: 0 })
    releaseDictationControl(id, token)
    const client = useAppStore.getState().client
    if (client.cancelVoiceCapture) await client.cancelVoiceCapture().catch(() => {})
  }, [detachLevel, id])

  const startRecording = useCallback(async () => {
    if (disabled) return
    const engineId = useAppStore.getState().appSettings.voice?.active_engine ?? null
    if (!engineId) { setGuideOpen(true); return }
    const client = useAppStore.getState().client
    const startFn = interviewFullDuplex && client.startInterviewVoiceCapture
      ? () => client.startInterviewVoiceCapture!()
      : client.startVoiceCapture ? () => client.startVoiceCapture!() : null
    if (!startFn) { setGuideOpen(true); return }
    setGuideOpen(false)
    captureCaret()

    const { granted, token, switchedFrom } = await acquireDictationControl(id)
    if (!granted || !mountedRef.current) return
    if (switchedFrom) pushToast({ tone: 'info', text: t('dictation.switchedControlToast') })
    activeTokenRef.current = token
    updateDictationControlState(id, { tccNeeded: false, runtimeNotice: null, rms: 0, rmsHistory: [], elapsedMs: 0 })
    const gen = ++opGenRef.current

    try {
      if (client.subscribeVoiceLevel) {
        const unlisten = await client.subscribeVoiceLevel((ev) => {
          if (!mountedRef.current || opGenRef.current !== gen || useAppStore.getState().client !== client) return
          const cap = variant === 'inline-bar' ? 10 : 6
          updateDictationControlState(id, (prev) => ({
            ...prev, rms: ev.rms, elapsedMs: ev.elapsed_ms, rmsHistory: [...prev.rmsHistory, ev.rms].slice(-cap),
          }))
        })
        if (!mountedRef.current || opGenRef.current !== gen || activeTokenRef.current !== token) { unlisten(); return }
        levelUnlistenRef.current = unlisten
      }
      await startFn()
      if (!mountedRef.current || opGenRef.current !== gen || activeTokenRef.current !== token) {
        detachLevel()
        void client.cancelVoiceCapture?.().catch(() => {})
        releaseDictationControl(id, token)
      }
    } catch (err) {
      detachLevel()
      if (opGenRef.current !== gen) return
      if (activeTokenRef.current === token) activeTokenRef.current = undefined
      releaseDictationControl(id, token)
      const pe = normalizeProtocolError(err)
      if (pe.code === 'unauthorized') updateDictationControlState(id, { tccNeeded: true })
      else if (pe.code !== 'user_cancelled') {
        updateDictationControlState(id, { runtimeNotice: pe.message || t('dictation.runtimeInterrupted') })
      }
    }
  }, [captureCaret, detachLevel, disabled, id, interviewFullDuplex, pushToast, t, variant])

  const togglePolish = useCallback(() => {
    const polish = getDictationControlState(id).polish
    if (!polish) return
    const cur = latestValueRef.current
    const from = polish.showingPolished ? polish.polishedText : polish.rawText
    const to = polish.showingPolished ? polish.rawText : polish.polishedText
    if (cur.slice(polish.insertStart, polish.insertEnd) !== from) {
      updateDictationControlState(id, { polish: null })
      return
    }
    const next = `${cur.slice(0, polish.insertStart)}${to}${cur.slice(polish.insertEnd)}`
    const nextEnd = polish.insertStart + to.length
    latestValueRef.current = next
    updateDictationControlState(id, {
      polish: { ...polish, showingPolished: !polish.showingPolished, insertEnd: nextEnd },
    })
    latestOnChangeRef.current(next)
  }, [id])

  const handleRequestTcc = useCallback(async () => {
    updateDictationControlState(id, { tccRequesting: true })
    const row = await requestSystemPermission('microphone')
    updateDictationControlState(id, { tccRequesting: false, tccNeeded: false })
    if (row?.status === 'granted') void startRecording()
  }, [id, requestSystemPermission, startRecording])

  const dismissNotice = useCallback(() => updateDictationControlState(id, { runtimeNotice: null }), [id])
  const dismissPolish = useCallback(() => updateDictationControlState(id, { polish: null }), [id])

  const ownerMethodsRef = useRef<DictationMutexOwner>({ commitAndRelease: () => {}, abortAndRelease: () => {} })
  useEffect(() => {
    ownerMethodsRef.current = {
      commitAndRelease: commitRecording, abortAndRelease: abortRecording, startRecording,
      togglePolish, requestTcc: handleRequestTcc, dismissNotice, dismissPolish,
    }
  }, [commitRecording, abortRecording, startRecording, togglePolish, handleRequestTcc, dismissNotice, dismissPolish])

  // Register stable proxy once per [isController, id] so prop/setting changes never abort active capture.
  useEffect(() => {
    if (!isController) return
    const unregister = registerDictationControl(id, {
      commitAndRelease: () => ownerMethodsRef.current.commitAndRelease(),
      abortAndRelease: () => ownerMethodsRef.current.abortAndRelease(),
      startRecording: () => ownerMethodsRef.current.startRecording?.(),
      togglePolish: () => ownerMethodsRef.current.togglePolish?.(),
      requestTcc: () => ownerMethodsRef.current.requestTcc?.(),
      dismissNotice: () => ownerMethodsRef.current.dismissNotice?.(),
      dismissPolish: () => ownerMethodsRef.current.dismissPolish?.(),
    })
    return () => { unregister(); clearDictationControlState(id) }
  }, [isController, id])

  const handleToggle = useCallback(() => {
    if (phase === 'recording') void commitRecording()
    else if (phase === 'transcribing') void abortRecording()
    else void startRecording()
  }, [abortRecording, commitRecording, phase, startRecording])

  useEffect(() => {
    if (!isController) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isComposingEvent(e)) return
      const el = inputRef.current
      const isFocused = Boolean(el && document.activeElement === el)
      if (isFocused && matches(e, bindingFor('toggleVoiceDictation'), isMac)) {
        e.preventDefault(); e.stopPropagation(); handleToggle(); return
      }
      const curPolish = getDictationControlState(id).polish
      if (isFocused && curPolish?.showingPolished && (isMac ? e.metaKey : e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'z') {
        e.preventDefault(); e.stopPropagation(); togglePolish(); return
      }
      if (isOwner && phase === 'recording') {
        if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); void abortRecording(); el?.focus() }
        else if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey && isFocused) {
          e.preventDefault(); e.stopPropagation(); void commitRecording()
        }
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [isController, id, abortRecording, commitRecording, handleToggle, inputRef, isOwner, phase, togglePolish])

  const shortcutLabel = formatBinding(bindingFor('toggleVoiceDictation'), isMac)
  const dispatchCommit = () => void (isController ? commitRecording() : getDictationOwner(id)?.commitAndRelease())
  const dispatchAbort = () => void (isController ? abortRecording() : getDictationOwner(id)?.abortAndRelease())
  const dispatchRetry = () => void (isController ? startRecording() : getDictationOwner(id)?.startRecording?.())
  const dispatchTogglePolish = () => (isController ? togglePolish() : getDictationOwner(id)?.togglePolish?.())
  const dispatchRequestTcc = () => void (isController ? handleRequestTcc() : getDictationOwner(id)?.requestTcc?.())
  const dispatchDismissNotice = () => (isController ? dismissNotice() : getDictationOwner(id)?.dismissNotice?.())
  const dispatchDismissPolish = () => (isController ? dismissPolish() : getDictationOwner(id)?.dismissPolish?.())

  const guide = <DictationGuidePopover open={guideOpen} triggerRef={triggerRef} popRef={guidePopRef} onClose={() => { setGuideOpen(false); triggerRef.current?.focus() }} onOpenSettings={() => { setGuideOpen(false); openSettingsOnTab('voice') }} />
  const polishEl = ctrlState.polish ? <DictationPolishPill id={id} showingPolished={ctrlState.polish.showingPolished} onToggle={dispatchTogglePolish} onDismiss={dispatchDismissPolish} /> : null
  const activeBar = showBar && (phase === 'recording' || phase === 'transcribing')
    ? <DictationActiveBar id={id} variant={variant} phase={phase} rms={ctrlState.rms} rmsHistory={ctrlState.rmsHistory} elapsedMs={ctrlState.elapsedMs} onAbort={dispatchAbort} onCommit={dispatchCommit} />
    : null
  const noticeEl = showBar ? <DictationStatusNotice tccNeeded={ctrlState.tccNeeded} tccRequesting={ctrlState.tccRequesting} runtimeNotice={ctrlState.runtimeNotice} onRequestTcc={dispatchRequestTcc} onOpenSysSettings={() => void openSystemPermissionSettings('microphone')} onRetry={dispatchRetry} onDismissNotice={dispatchDismissNotice} /> : null
  const micBtn = <DictationMicButton triggerRef={triggerRef} id={id} variant={variant} phase={phase} activeEngine={activeEngine} disabled={disabled} shortcutLabel={shortcutLabel} onClick={handleToggle} />

  if (variant === 'compact-inline') {
    return (
      <>
        {polishEl && <div className="pointer-events-auto absolute -top-7 right-1.5 z-10">{polishEl}</div>}
        {activeBar ? (
          <div className="pointer-events-auto absolute right-1.5 bottom-1.5 left-1.5 z-10">{activeBar}</div>
        ) : (
          <div className={`pointer-events-auto absolute right-1.5 bottom-1.5 z-10 flex items-center gap-1 ${className}`}>
            {noticeEl}
            {micBtn}
          </div>
        )}
        {guide}
      </>
    )
  }

  return (
    <div className={`flex flex-col gap-1 ${className}`}>
      {showBar && polishEl}
      {activeBar}
      {noticeEl}
      {showTrigger && micBtn}
      {guide}
    </div>
  )
}
