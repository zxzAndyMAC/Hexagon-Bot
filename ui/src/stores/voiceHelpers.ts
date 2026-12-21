// Pure helpers and types for Wave 3.4B Dual-Track Native Voice STT Slice (D40 anti-bloat).
import {
  isValidVoiceLanguageHint,
  MAX_VOICE_CUSTOM_HOTWORDS,
  MAX_VOICE_HOTWORD_BYTES,
  type SessionId,
  type SttEngineId,
  type SttModelStatus,
  type VoiceSettings,
  type VoiceTrack,
} from '@hexagon/protocol-ts'

export type VoiceCapturePhase =
  | 'idle'
  | 'unconfigured'
  | 'permission_needed'
  | 'recording'
  | 'transcribing'
  | 'ready'

export interface VoiceReversiblePolish {
  sessionId: SessionId
  rawText: string
  polishedText: string
  showingPolished: boolean
  insertStart: number
  insertEnd: number
  fallbackReason?: string | null
}

export interface VoiceInsertionOutcome {
  insertedText: string
  selectionStart: number
  selectionEnd: number
  usedPolish: boolean
}

export interface VoiceSlice {
  sttModels: SttModelStatus[]
  sttModelsLoading: boolean
  voiceCapturePhase: VoiceCapturePhase
  voiceRms: number
  voiceRmsHistory: number[]
  voiceElapsedMs: number
  voiceError: string | null
  voiceReversiblePolish: VoiceReversiblePolish | null
  voiceActiveSessionId: SessionId | null
  voicePermissionRequesting: boolean

  refreshSttModels: () => Promise<SttModelStatus[]>
  startSttModelDownload: (engineId: SttEngineId) => Promise<boolean>
  cancelSttModelDownload: (engineId: SttEngineId) => Promise<boolean>
  deleteSttModel: (engineId: SttEngineId) => Promise<boolean>
  updateVoiceSettings: (patch: Partial<VoiceSettings>) => Promise<VoiceSettings | null>
  beginVoiceCapture: (sessionId: SessionId) => Promise<boolean>
  requestVoiceMicPermission: (sessionId: SessionId) => Promise<boolean>
  openVoiceMicSystemSettings: () => Promise<void>
  finishVoiceCapture: (
    sessionId: SessionId,
    cursor?: { start: number; end: number } | null,
  ) => Promise<VoiceInsertionOutcome | null>
  cancelVoiceCapture: () => Promise<void>
  dismissVoiceOverlay: () => void
  toggleVoicePolishVersion: (sessionId: SessionId) => { selectionStart: number; selectionEnd: number } | null
  revertVoicePolishToRaw: (sessionId: SessionId) => { selectionStart: number; selectionEnd: number } | null
  dismissVoicePolish: () => void
  onVoiceDraftEdited: (sessionId: SessionId) => void
  onVoiceSessionChange: (sessionId: SessionId | null) => void
  resetVoiceTransient: () => Promise<void>
}

export const RMS_BAR_COUNT = 10
const textEncoder = new TextEncoder()

export const LOCAL_STT_ENGINES = new Set<SttEngineId>([
  'sense_voice_small_local',
  'whisper_large_v3_turbo_local',
  'apple_speech_analyzer',
])

export const CLOUD_STT_ENGINES = new Set<SttEngineId>([
  'groq_whisper_turbo',
  'bailian_asr',
  'open_ai_transcribe',
  'doubao_asr',
])

export function trackForSttEngine(engineId: SttEngineId): VoiceTrack {
  return LOCAL_STT_ENGINES.has(engineId) ? 'local' : 'cloud'
}

function stripControlChars(input: string): string {
  let out = ''
  for (let i = 0; i < input.length; i += 1) {
    const code = input.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) continue
    out += input[i]
  }
  return out
}

export function sanitizeVoiceHotwords(rawList: string[]): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of rawList) {
    const cleaned = stripControlChars(item).trim()
    if (!cleaned) continue
    if (textEncoder.encode(cleaned).length > MAX_VOICE_HOTWORD_BYTES) continue
    const key = cleaned.toLowerCase()
    if (seen.has(key)) continue
    seen.add(key)
    out.push(cleaned)
    if (out.length >= MAX_VOICE_CUSTOM_HOTWORDS) break
  }
  return out
}

export function parseVoiceHotwordsInput(input: string): string[] {
  return sanitizeVoiceHotwords(input.split(/[,，\n]+/))
}

export function hasActiveDownload(models: SttModelStatus[]): boolean {
  return models.some((m) => m.phase.kind === 'downloading' || m.phase.kind === 'verifying')
}

export function upsertModelStatus(models: SttModelStatus[], incoming: SttModelStatus): SttModelStatus[] {
  const idx = models.findIndex((m) => m.engine_id === incoming.engine_id)
  if (idx === -1) return [...models, incoming]
  const next = [...models]
  next[idx] = incoming
  return next
}

export function normalizeVoiceSettings(raw: VoiceSettings | null | undefined): VoiceSettings {
  return {
    enabled_track: raw?.enabled_track ?? null,
    active_engine: raw?.active_engine ?? null,
    language_hint: raw?.language_hint && isValidVoiceLanguageHint(raw.language_hint) ? raw.language_hint : 'auto',
    custom_hotwords: sanitizeVoiceHotwords(raw?.custom_hotwords ?? []),
    ai_polish_enabled: raw?.ai_polish_enabled ?? true,
  }
}

export function mergeVoiceSettings(current: VoiceSettings, patch: Partial<VoiceSettings>): VoiceSettings {
  const nextTrack =
    patch.enabled_track !== undefined
      ? patch.enabled_track
      : patch.active_engine
        ? trackForSttEngine(patch.active_engine)
        : current.enabled_track ?? null
  let nextEngine =
    patch.active_engine !== undefined ? patch.active_engine : current.active_engine ?? null
  // Strictly never mix tracks: if track changed and previous engine belongs to the other track, clear active_engine.
  if (nextTrack && nextEngine && trackForSttEngine(nextEngine) !== nextTrack) {
    nextEngine = null
  }
  const nextLang =
    patch.language_hint && isValidVoiceLanguageHint(patch.language_hint)
      ? patch.language_hint
      : current.language_hint ?? 'auto'
  const nextHotwords =
    patch.custom_hotwords !== undefined
      ? sanitizeVoiceHotwords(patch.custom_hotwords)
      : current.custom_hotwords ?? []
  const nextPolish =
    patch.ai_polish_enabled !== undefined ? patch.ai_polish_enabled : current.ai_polish_enabled ?? true

  return {
    enabled_track: nextTrack,
    active_engine: nextEngine,
    language_hint: nextLang,
    custom_hotwords: nextHotwords,
    ai_polish_enabled: nextPolish,
  }
}
