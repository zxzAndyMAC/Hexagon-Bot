// Wave 3.4B Dual-Track Native Voice STT Slice (D36-6 / D40 anti-bloat).
// Strict security & resource invariants:
// - Zero audio bytes ever enter WebView JS (native AVAudioEngine -> UDS VoiceAudio).
// - Idle 0 subscriptions: `stt_model_download` stream is active ONLY while a download/verify is in flight.
// - Strict `client` + `epoch` + `captureSeq` concurrency guards; zero red error toast on TCC cancel.
// - Reversible AI polish preserves `raw_text` & insertion offsets for 1-click toggle and Cmd+Z undo.
import type { VoiceSettings } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type StreamSubscriptionHandle,
} from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'
import {
  hasActiveDownload,
  mergeVoiceSettings,
  normalizeVoiceSettings,
  RMS_BAR_COUNT,
  upsertModelStatus,
  type VoiceReversiblePolish,
  type VoiceSlice,
} from './voiceHelpers'

export {
  CLOUD_STT_ENGINES,
  LOCAL_STT_ENGINES,
  parseVoiceHotwordsInput,
  sanitizeVoiceHotwords,
  trackForSttEngine,
  type VoiceCapturePhase,
  type VoiceInsertionOutcome,
  type VoiceReversiblePolish,
  type VoiceSlice,
} from './voiceHelpers'

export function createVoiceSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): VoiceSlice {
  let voiceEpoch = 0
  let captureSeq = 0
  let startingCapture = false
  let downloadSub: StreamSubscriptionHandle | null = null
  let downloadSubClient: unknown = null
  let voiceLevelUnlisten: (() => void) | null = null

  const detachVoiceLevel = () => {
    if (voiceLevelUnlisten) {
      const fn = voiceLevelUnlisten
      voiceLevelUnlisten = null
      try {
        fn()
      } catch {
        // ignore unlisten failure on teardown
      }
    }
  }

  const detachDownloadSub = async () => {
    const sub = downloadSub
    downloadSub = null
    downloadSubClient = null
    if (sub) {
      await sub.unsubscribe().catch(() => {})
    }
  }

  const ensureDownloadSub = async (epoch: number) => {
    const client = get().client
    if (downloadSub && downloadSubClient === client) return
    await detachDownloadSub()
    if (get().client !== client || epoch !== voiceEpoch) return
    try {
      const sub = await client.subscribe(
        { kind: 'stt_model_download' },
        {
          onEvent: (payload) => {
            if (get().client !== client || epoch !== voiceEpoch) return
            if (payload.channel === 'stt_model_progress') {
              const nextModels = upsertModelStatus(get().sttModels, payload.status)
              set({ sttModels: nextModels } as Partial<T>)
              if (!hasActiveDownload(nextModels)) {
                void detachDownloadSub()
              }
            }
          },
        },
        { sinceSeq: null },
      )
      if (get().client !== client || epoch !== voiceEpoch) {
        await sub.unsubscribe().catch(() => {})
        return
      }
      downloadSub = sub
      downloadSubClient = client
    } catch {
      // Leave subscription detached if backend does not support stream yet
    }
  }

  const getVoiceSettings = (): VoiceSettings => normalizeVoiceSettings(get().appSettings.voice)

  const pushErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  return {
    sttModels: [],
    sttModelsLoading: false,
    voiceCapturePhase: 'idle',
    voiceRms: 0,
    voiceRmsHistory: [],
    voiceElapsedMs: 0,
    voiceError: null,
    voiceReversiblePolish: null,
    voiceActiveSessionId: null,
    voicePermissionRequesting: false,

    refreshSttModels: async () => {
      const client = get().client
      const epoch = voiceEpoch
      set({ sttModelsLoading: true } as Partial<T>)
      try {
        const res = await client.query({ op: 'list_stt_models' })
        if (get().client !== client || epoch !== voiceEpoch) return []
        if (res.op === 'stt_model_list') {
          set({ sttModels: res.models, sttModelsLoading: false } as Partial<T>)
          if (hasActiveDownload(res.models)) {
            await ensureDownloadSub(epoch)
          } else {
            await detachDownloadSub()
          }
          return res.models
        }
        set({ sttModelsLoading: false } as Partial<T>)
        return get().sttModels
      } catch {
        if (get().client !== client || epoch !== voiceEpoch) return []
        set({ sttModelsLoading: false } as Partial<T>)
        return get().sttModels
      }
    },

    startSttModelDownload: async (engineId) => {
      const client = get().client
      const epoch = voiceEpoch
      await ensureDownloadSub(epoch)
      if (get().client !== client || epoch !== voiceEpoch) return false
      try {
        const res = await client.command({ op: 'start_stt_model_download', engine_id: engineId })
        if (get().client !== client || epoch !== voiceEpoch) return false
        return res.op === 'stt_model_download_started'
      } catch (err) {
        if (get().client === client && epoch === voiceEpoch) {
          pushErr(err)
          if (!hasActiveDownload(get().sttModels)) {
            void detachDownloadSub()
          }
        }
        return false
      }
    },

    cancelSttModelDownload: async (engineId) => {
      const client = get().client
      const epoch = voiceEpoch
      try {
        const res = await client.command({ op: 'cancel_stt_model_download', engine_id: engineId })
        if (get().client !== client || epoch !== voiceEpoch) return false
        if (res.op === 'stt_model_download_cancelled') {
          const next = get().sttModels.map((m) =>
            m.engine_id === engineId ? { ...m, phase: { kind: 'not_installed' as const } } : m,
          )
          set({ sttModels: next } as Partial<T>)
          if (!hasActiveDownload(next)) {
            await detachDownloadSub()
          }
          return true
        }
        return false
      } catch (err) {
        if (get().client === client && epoch === voiceEpoch) pushErr(err)
        return false
      }
    },

    deleteSttModel: async (engineId) => {
      const client = get().client
      const epoch = voiceEpoch
      try {
        const res = await client.command({ op: 'delete_stt_model', engine_id: engineId })
        if (get().client !== client || epoch !== voiceEpoch) return false
        if (res.op === 'stt_model_deleted') {
          const next = get().sttModels.map((m) =>
            m.engine_id === engineId
              ? { ...m, worker_warm: false, idle_unload_in_secs: null, phase: { kind: 'not_installed' as const } }
              : m,
          )
          set({ sttModels: next } as Partial<T>)
          if (!hasActiveDownload(next)) {
            await detachDownloadSub()
          }
          return true
        }
        return false
      } catch (err) {
        if (get().client === client && epoch === voiceEpoch) pushErr(err)
        return false
      }
    },

    updateVoiceSettings: async (patch) => {
      const merged = mergeVoiceSettings(getVoiceSettings(), patch)
      const updated = await get().updateAppSettings({ voice: merged })
      return updated?.voice ?? merged
    },

    beginVoiceCapture: async (sessionId) => {
      if (
        startingCapture ||
        get().voiceCapturePhase === 'recording' ||
        get().voiceCapturePhase === 'transcribing'
      ) {
        return false
      }
      const settings = getVoiceSettings()
      const engineId = settings.active_engine ?? null
      if (!engineId) {
        set({
          voiceCapturePhase: 'unconfigured',
          voiceActiveSessionId: sessionId,
          voiceError: null,
        } as Partial<T>)
        return false
      }

      const client = get().client
      if (!client.startVoiceCapture || !client.subscribeVoiceLevel) {
        if (client.mode === 'tauri') {
          pushErr(
            new ProtocolErrorException({
              code: 'unsupported',
              message: i18n.t('voice.bridgeUnavailable'),
              retryable: false,
              recovery_action: { kind: 'none' },
            }),
          )
        }
        return false
      }

      startingCapture = true
      const epoch = voiceEpoch
      const seq = ++captureSeq
      detachVoiceLevel()
      set({
        voiceError: null,
        voiceRms: 0,
        voiceRmsHistory: [],
        voiceElapsedMs: 0,
        voiceActiveSessionId: sessionId,
      } as unknown as Partial<T>)

      try {
        const unlisten = await client.subscribeVoiceLevel((ev) => {
          if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) return
          if (get().voiceCapturePhase !== 'recording') return
          set((s) => {
            const nextHist = [...s.voiceRmsHistory, ev.rms].slice(-RMS_BAR_COUNT)
            return {
              voiceRms: ev.rms,
              voiceRmsHistory: nextHist,
              voiceElapsedMs: ev.elapsed_ms,
            } as Partial<T>
          })
        })
        if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) {
          unlisten()
          return false
        }
        voiceLevelUnlisten = unlisten

        await client.startVoiceCapture()
        if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) {
          detachVoiceLevel()
          void client.cancelVoiceCapture?.().catch(() => {})
          return false
        }
        set({
          voiceCapturePhase: 'recording',
          voiceActiveSessionId: sessionId,
          voiceError: null,
        } as Partial<T>)
        return true
      } catch (err) {
        detachVoiceLevel()
        if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) return false
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set({
            voiceCapturePhase: 'permission_needed',
            voiceActiveSessionId: sessionId,
            voiceError: null,
          } as Partial<T>)
          return false
        }
        if (pe.code === 'user_cancelled') {
          set({ voiceCapturePhase: 'idle', voiceError: null } as Partial<T>)
          return false
        }
        set({ voiceCapturePhase: 'idle', voiceError: formatProtocolErrorMessage(pe) } as Partial<T>)
        pushErr(pe)
        return false
      } finally {
        if (seq === captureSeq) {
          startingCapture = false
        }
      }
    },

    requestVoiceMicPermission: async (sessionId) => {
      const client = get().client
      const epoch = voiceEpoch
      const reqSeq = captureSeq
      set({ voicePermissionRequesting: true } as Partial<T>)
      try {
        const row = await get().requestSystemPermission('microphone')
        if (get().client !== client || epoch !== voiceEpoch) return false
        set({ voicePermissionRequesting: false } as Partial<T>)
        if (reqSeq !== captureSeq || get().activeSessionId !== sessionId) {
          if (get().voiceCapturePhase === 'permission_needed' && get().voiceActiveSessionId === sessionId) {
            set({ voiceCapturePhase: 'idle', voiceActiveSessionId: null, voiceError: null } as Partial<T>)
          }
          return false
        }
        if (row?.status === 'granted') {
          return await get().beginVoiceCapture(sessionId)
        }
        // User denied or cancelled macOS TCC sheet: remain calm with zero red error toast.
        set({ voiceCapturePhase: 'idle', voiceError: null } as Partial<T>)
        return false
      } catch {
        if (get().client === client && epoch === voiceEpoch) {
          set({ voicePermissionRequesting: false } as Partial<T>)
          if (reqSeq === captureSeq && get().activeSessionId === sessionId) {
            set({ voiceCapturePhase: 'idle', voiceError: null } as Partial<T>)
          }
        }
        return false
      }
    },

    openVoiceMicSystemSettings: async () => {
      await get().openSystemPermissionSettings('microphone')
    },

    finishVoiceCapture: async (sessionId, cursor = null) => {
      const state = get()
      if (state.voiceCapturePhase !== 'recording') return null
      const client = state.client
      const settings = getVoiceSettings()
      const engineId = settings.active_engine
      if (!engineId || !client.stopAndTranscribeVoice) {
        detachVoiceLevel()
        set({ voiceCapturePhase: 'idle' } as Partial<T>)
        return null
      }

      const epoch = voiceEpoch
      const seq = captureSeq
      detachVoiceLevel()
      set({ voiceCapturePhase: 'transcribing', voiceError: null } as Partial<T>)

      const snap = state.snapshots[sessionId]
      const ws = snap?.summary.workspace ?? state.sessions.find((s) => s.session_id === sessionId)?.workspace
      const workspaceScopeId = ws && ws.kind !== 'unbound' ? ws.scope_id : null

      try {
        const result = await client.stopAndTranscribeVoice({
          sessionId,
          workspaceScopeId,
          engineId,
          languageHint: settings.language_hint ?? 'auto',
          aiPolish: settings.ai_polish_enabled ?? true,
        })
        if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) return null

        const usedPolish = Boolean(result.used_polish && result.polished_text && result.polished_text.length > 0)
        const insertedText = usedPolish ? (result.polished_text as string) : result.raw_text
        const currentDraft = get().draftsBySession[sessionId] ?? ''
        const start = Math.max(0, Math.min(cursor?.start ?? currentDraft.length, currentDraft.length))
        const end = Math.max(start, Math.min(cursor?.end ?? start, currentDraft.length))
        const nextDraft = `${currentDraft.slice(0, start)}${insertedText}${currentDraft.slice(end)}`
        const insertEnd = start + insertedText.length

        get().setSessionDraft(sessionId, nextDraft)
        const reversible: VoiceReversiblePolish | null =
          usedPolish && result.polished_text && result.polished_text !== result.raw_text
            ? {
                sessionId,
                rawText: result.raw_text,
                polishedText: result.polished_text,
                showingPolished: true,
                insertStart: start,
                insertEnd,
                fallbackReason: result.fallback_reason ?? null,
              }
            : null

        set({
          voiceCapturePhase: 'ready',
          voiceRms: 0,
          voiceRmsHistory: [],
          voiceElapsedMs: 0,
          voiceError: null,
          voiceReversiblePolish: reversible,
        } as unknown as Partial<T>)

        return {
          insertedText,
          selectionStart: insertEnd,
          selectionEnd: insertEnd,
          usedPolish,
        }
      } catch (err) {
        if (get().client !== client || epoch !== voiceEpoch || seq !== captureSeq) return null
        const pe = normalizeProtocolError(err)
        set({
          voiceCapturePhase: 'idle',
          voiceRms: 0,
          voiceRmsHistory: [],
          voiceElapsedMs: 0,
          voiceError: pe.code === 'user_cancelled' ? null : formatProtocolErrorMessage(pe),
        } as unknown as Partial<T>)
        if (pe.code !== 'user_cancelled') pushErr(pe)
        return null
      }
    },

    cancelVoiceCapture: async () => {
      captureSeq += 1
      startingCapture = false
      detachVoiceLevel()
      const client = get().client
      const wasActive =
        get().voiceCapturePhase === 'recording' || get().voiceCapturePhase === 'transcribing'
      set({
        voiceCapturePhase: 'idle',
        voiceRms: 0,
        voiceRmsHistory: [],
        voiceElapsedMs: 0,
        voiceError: null,
        voiceActiveSessionId: null,
      } as unknown as Partial<T>)
      if (wasActive && client.cancelVoiceCapture) {
        await client.cancelVoiceCapture().catch(() => {})
      }
    },

    dismissVoiceOverlay: () => {
      if (
        get().voiceCapturePhase === 'unconfigured' ||
        get().voiceCapturePhase === 'permission_needed' ||
        get().voiceCapturePhase === 'ready'
      ) {
        set({ voiceCapturePhase: 'idle', voiceError: null } as Partial<T>)
      }
    },

    toggleVoicePolishVersion: (sessionId) => {
      const pol = get().voiceReversiblePolish
      if (!pol || pol.sessionId !== sessionId) return null
      const draft = get().draftsBySession[sessionId] ?? ''
      const currentSegment = pol.showingPolished ? pol.polishedText : pol.rawText
      const targetSegment = pol.showingPolished ? pol.rawText : pol.polishedText
      if (draft.slice(pol.insertStart, pol.insertEnd) !== currentSegment) {
        set({ voiceReversiblePolish: null } as Partial<T>)
        return null
      }
      const nextDraft = `${draft.slice(0, pol.insertStart)}${targetSegment}${draft.slice(pol.insertEnd)}`
      const nextEnd = pol.insertStart + targetSegment.length
      get().setSessionDraft(sessionId, nextDraft)
      set({
        voiceReversiblePolish: {
          ...pol,
          showingPolished: !pol.showingPolished,
          insertEnd: nextEnd,
        },
      } as Partial<T>)
      return { selectionStart: nextEnd, selectionEnd: nextEnd }
    },

    revertVoicePolishToRaw: (sessionId) => {
      const pol = get().voiceReversiblePolish
      if (!pol || pol.sessionId !== sessionId || !pol.showingPolished) return null
      return get().toggleVoicePolishVersion(sessionId)
    },

    dismissVoicePolish: () => set({ voiceReversiblePolish: null } as Partial<T>),

    onVoiceDraftEdited: (sessionId) => {
      const pol = get().voiceReversiblePolish
      if (pol && pol.sessionId === sessionId) {
        set({ voiceReversiblePolish: null } as Partial<T>)
      }
    },

    onVoiceSessionChange: (sessionId) => {
      const state = get()
      if (state.voiceActiveSessionId && state.voiceActiveSessionId !== sessionId) {
        void get().cancelVoiceCapture()
      }
      if (state.voiceReversiblePolish && state.voiceReversiblePolish.sessionId !== sessionId) {
        set({ voiceReversiblePolish: null } as Partial<T>)
      }
    },

    resetVoiceTransient: async () => {
      voiceEpoch += 1
      captureSeq += 1
      startingCapture = false
      detachVoiceLevel()
      const client = get().client
      const wasActive =
        get().voiceCapturePhase === 'recording' || get().voiceCapturePhase === 'transcribing'
      set({
        sttModels: [],
        sttModelsLoading: false,
        voiceCapturePhase: 'idle',
        voiceRms: 0,
        voiceRmsHistory: [],
        voiceElapsedMs: 0,
        voiceError: null,
        voiceReversiblePolish: null,
        voiceActiveSessionId: null,
        voicePermissionRequesting: false,
      } as unknown as Partial<T>)
      await detachDownloadSub()
      if (wasActive && client.cancelVoiceCapture) {
        await client.cancelVoiceCapture().catch(() => {})
      }
    },
  }
}
