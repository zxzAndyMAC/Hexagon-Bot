// Pure Wave 3.5 Hiring & Speech helpers (zero side effects, zero hardcoded vendor literals).
import {
  containsPlaintextCredential,
  MAX_BOT_EMOTION_SCALE_TENTHS,
  MAX_BOT_LOUDNESS_RATE,
  MAX_BOT_SPEECH_RATE,
  MAX_PERSONA_STYLE_BYTES,
  MAX_SPEAKER_ID_BYTES,
  MIN_BOT_EMOTION_SCALE_TENTHS,
  MIN_BOT_LOUDNESS_RATE,
  MIN_BOT_SPEECH_RATE,
  type BotVoiceProfile,
  type CandidateRejectTag,
  type DoubaoTtsResourceId,
  type PersonaOverlay,
  type SpeechDiagnosticCode,
  type TimelineEntry,
  type TtsEngineId,
} from '@hexagon/protocol-ts'

const encoder = new TextEncoder()

export function utf8ByteLength(text: string): number {
  return encoder.encode(text).byteLength
}

export function clampEmotionScaleTenths(value: number, calmMode: boolean): number {
  if (calmMode) return MIN_BOT_EMOTION_SCALE_TENTHS
  const rounded = Math.round(value)
  return Math.max(MIN_BOT_EMOTION_SCALE_TENTHS, Math.min(MAX_BOT_EMOTION_SCALE_TENTHS, rounded))
}

export function clampSpeechRate(value: number): number {
  return Math.max(MIN_BOT_SPEECH_RATE, Math.min(MAX_BOT_SPEECH_RATE, Math.round(value)))
}

export function clampLoudnessRate(value: number): number {
  return Math.max(MIN_BOT_LOUDNESS_RATE, Math.min(MAX_BOT_LOUDNESS_RATE, Math.round(value)))
}

export type PersonaStyleValidation =
  | { ok: true; byteLength: number }
  | { ok: false; byteLength: number; reason: 'too_long' | 'secret_detected' | 'control_char' }

export function validatePersonaStyleMarkdown(text: string): PersonaStyleValidation {
  const byteLength = utf8ByteLength(text)
  if (byteLength > MAX_PERSONA_STYLE_BYTES) {
    return { ok: false, byteLength, reason: 'too_long' }
  }
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || (code >= 0x7f && code <= 0x9f)) {
      return { ok: false, byteLength, reason: 'control_char' }
    }
  }
  if (containsPlaintextCredential(text)) {
    return { ok: false, byteLength, reason: 'secret_detected' }
  }
  return { ok: true, byteLength }
}

export function normalizePersonaOverlay(raw: PersonaOverlay | null | undefined): PersonaOverlay {
  const calmMode = Boolean(raw?.calm_mode)
  const vp: BotVoiceProfile | null = raw?.voice_profile
    ? {
        ...raw.voice_profile,
        speech_rate: clampSpeechRate(raw.voice_profile.speech_rate ?? 0),
        loudness_rate: clampLoudnessRate(raw.voice_profile.loudness_rate ?? 0),
        emotion_scale_tenths: clampEmotionScaleTenths(raw.voice_profile.emotion_scale_tenths ?? 10, calmMode),
        tone_hint: calmMode ? null : (raw.voice_profile.tone_hint ?? null),
      }
    : null
  return {
    enabled: Boolean(raw?.enabled),
    calm_mode: calmMode,
    style_markdown: raw?.style_markdown ?? '',
    voice_profile: vp,
    persona_rev: raw?.persona_rev ?? 0,
  }
}

export function makeStableOfferCommandId(hiringId: string, candidateId: string | null | undefined): string {
  const suffix = candidateId ? candidateId.replace(/[^A-Za-z0-9_-]/g, '').slice(-16) : 'c0'
  const hid = hiringId.replace(/[^A-Za-z0-9_-]/g, '').slice(-24)
  return `offer_${hid}_${suffix}`
}

export const CANDIDATE_REJECT_TAGS: { tag: CandidateRejectTag; labelKey: string }[] = [
  { tag: 'too_verbose', labelKey: 'hiring.rejectTag.too_verbose' },
  { tag: 'needs_more_engineering_depth', labelKey: 'hiring.rejectTag.needs_more_engineering_depth' },
  { tag: 'prefer_calmer_persona', labelKey: 'hiring.rejectTag.prefer_calmer_persona' },
  { tag: 'style_mismatch', labelKey: 'hiring.rejectTag.style_mismatch' },
  { tag: 'wrong_domain_focus', labelKey: 'hiring.rejectTag.wrong_domain_focus' },
  { tag: 'too_cautious', labelKey: 'hiring.rejectTag.too_cautious' },
]

export interface TtsEngineOptionMeta {
  engineId: TtsEngineId
  iconKey: string
  titleKey: string
  descKey: string
  recommended?: boolean
  migrationWarningKey?: string
  localZeroBytes?: boolean
}

export const TTS_ENGINE_CATALOG: TtsEngineOptionMeta[] = [
  {
    engineId: 'doubao_tts3',
    iconKey: 'volcengine',
    titleKey: 'speech.engineDoubaoTts3Title',
    descKey: 'speech.engineDoubaoTts3Desc',
    recommended: true,
  },
  {
    engineId: 'apple_speech_synthesizer',
    iconKey: 'apple',
    titleKey: 'speech.engineAppleTtsTitle',
    descKey: 'speech.engineAppleTtsDesc',
    localZeroBytes: true,
  },
  {
    engineId: 'eleven_labs',
    iconKey: 'elevenlabs',
    titleKey: 'speech.engineElevenLabsTitle',
    descKey: 'speech.engineElevenLabsDesc',
  },
  {
    engineId: 'open_ai_tts',
    iconKey: 'openai',
    titleKey: 'speech.engineOpenAiTtsTitle',
    descKey: 'speech.engineOpenAiTtsDesc',
    migrationWarningKey: 'speech.engineOpenAiMigrationWarn',
  },
]

export interface DoubaoResourceCatalogItem {
  resourceId: DoubaoTtsResourceId
  wireLabel: string
  titleKey: string
  speakers: { speakerId: string; labelKey: string }[]
}

export const DEFAULT_DOUBAO_TTS_RESOURCE_ID: DoubaoTtsResourceId = 'seed_tts30'
export const DEFAULT_DOUBAO_SPEAKER_ID = 'multi_female_vv_v3_uranus_bigtts'
export const DEFAULT_DOUBAO_ASR_RESOURCE_ID = 'volc.seedasr.sauc.duration'

export const DOUBAO_TTS_RESOURCE_CATALOG: DoubaoResourceCatalogItem[] = [
  {
    resourceId: 'seed_tts30',
    wireLabel: 'doubao-seed-tts-3.0',
    titleKey: 'speech.resourceSeedTts30',
    speakers: [
      { speakerId: 'multi_female_vv_v3_uranus_bigtts', labelKey: 'speech.speakerVivi30' },
      { speakerId: 'multi_female_tuanzi_v3_uranus_bigtts', labelKey: 'speech.speakerTuanzi30' },
    ],
  },
  {
    resourceId: 'seed_tts20',
    wireLabel: 'seed-tts-2.0',
    titleKey: 'speech.resourceSeedTts20',
    speakers: [
      { speakerId: 'zh_female_vv_uranus_bigtts', labelKey: 'speech.speakerVivi20' },
      { speakerId: 'zh_male_taocheng_uranus_bigtts', labelKey: 'speech.speakerTaocheng20' },
      { speakerId: 'en_female_dacey_uranus_bigtts', labelKey: 'speech.speakerDacey20' },
    ],
  },
  {
    resourceId: 'seed_icl20',
    wireLabel: 'seed-icl-2.0',
    titleKey: 'speech.resourceSeedIcl20',
    speakers: [
      { speakerId: 'S_custom_voice_icl20_demo', labelKey: 'speech.speakerIclCustom20' },
    ],
  },
  {
    resourceId: 'seed_tts10',
    wireLabel: 'seed-tts-1.0',
    titleKey: 'speech.resourceSeedTts10',
    speakers: [
      { speakerId: 'zh_female_shuangkuaisisi_moon_bigtts', labelKey: 'speech.speakerSisi10' },
      { speakerId: 'zh_male_wennuanahu_moon_bigtts', labelKey: 'speech.speakerAhu10' },
      { speakerId: 'zh_female_qinqienvsheng_moon_bigtts', labelKey: 'speech.speakerQinqin10' },
    ],
  },
]

export function isSpeakerCompatibleWithResource(
  resourceId: DoubaoTtsResourceId,
  speakerId: string,
): boolean {
  const trimmed = speakerId.trim()
  if (!trimmed) return true
  const isV3Preset = trimmed.includes('_v3_uranus_bigtts')
  const isV2Preset = !isV3Preset && trimmed.includes('_uranus_bigtts')
  const isV1Preset =
    trimmed.includes('_moon_bigtts') ||
    trimmed.includes('_mars_bigtts') ||
    trimmed.includes('_wvae_bigtts')
  const isIcl20 = trimmed.startsWith('S_') || trimmed.startsWith('icl_')
  const isLegacyBv = trimmed.startsWith('BV')
  const isDialogOnly =
    trimmed.includes('_jupiter_bigtts') ||
    (trimmed.startsWith('saturn_') && trimmed.endsWith('_tob'))

  if (resourceId === 'seed_tts30') {
    if (isV2Preset || isV1Preset || isLegacyBv || isDialogOnly || trimmed.startsWith('icl_')) {
      return false
    }
    return true
  }
  if (resourceId === 'seed_tts20') {
    return isV2Preset && !isIcl20 && !isLegacyBv && !isDialogOnly && !isV1Preset
  }
  if (resourceId === 'seed_icl20') {
    return isIcl20
  }
  if (resourceId === 'seed_tts10') {
    return isV1Preset && !isV3Preset && !isV2Preset && !isIcl20 && !isLegacyBv && !isDialogOnly
  }
  return true
}

export function diagnosticHintKey(code: SpeechDiagnosticCode): string {
  switch (code) {
    case 'ok':
      return 'speech.diag.ok'
    case 'missing_credential':
      return 'speech.diag.missing_credential'
    case 'auth_rejected':
      return 'speech.diag.auth_rejected'
    case 'iam_key_misuse':
      return 'speech.diag.iam_key_misuse'
    case 'resource_speaker_mismatch':
      return 'speech.diag.resource_speaker_mismatch'
    case 'rate_limited':
      return 'speech.diag.rate_limited'
    case 'network_timeout':
      return 'speech.diag.network_timeout'
    case 'local_fallback_active':
      return 'speech.diag.local_fallback_active'
    case 'audio_device_unavailable':
      return 'speech.diag.audio_device_unavailable'
    case 'unsupported_platform':
      return 'speech.diag.unsupported_platform'
    default:
      return 'speech.diag.upstream_error'
  }
}

export type SpeakerIdValidation =
  | { ok: true; trimmed: string }
  | { ok: false; reason: 'empty' | 'too_long' | 'control_char' | 'secret_detected' }

/** Matches `crates/hex-desktop/src/bridge/validation.rs` speaker_id constraints fail-closed. */
export function validateSpeakerId(raw: string): SpeakerIdValidation {
  const trimmed = raw.trim()
  if (trimmed.length === 0) return { ok: false, reason: 'empty' }
  if (utf8ByteLength(trimmed) > MAX_SPEAKER_ID_BYTES) return { ok: false, reason: 'too_long' }
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) {
      return { ok: false, reason: 'control_char' }
    }
  }
  if (containsPlaintextCredential(trimmed)) return { ok: false, reason: 'secret_detected' }
  return { ok: true, trimmed }
}

export interface PassiveHiringSuggestion {
  roleTitleKey: string
  customTitle?: string | null
  roleIntent: string
  summaryKey: string
  customSummary?: string | null
  suggestedSkills: string[]
  sourceSeq?: number
}

const HIRING_GAP_RE =
  /(?:还缺什么角色|缺一个|补一个|招一个|招个|招名|招位|招募|招聘|雇(?:个|一个|一名|一位)?|面试(?:一个|个|一名|一位)|增补.*?(?:角色|岗位|工程师|评审)|(?:请|帮我|想|要|可以|能)?(?:找个|找一个|找一名|新建一个|新建一名|建一个|配一个|配个|请个|请一个)[^，。！？,.!?\n;；:：]{0,20}?(?:领班|专家|助手|员工|评审|顾问|架构师|工程师|分析师|设计师|讲解员|主持人|测试|写手|专员|经理|运维|文案|客服|bot|agent)|need a (?:[A-Za-z0-9_-]+\s+){0,5}(?:specialist|reviewer|engineer|bot|agent|host|narrator|writer|analyst|designer|manager|ops|copywriter|support)|missing role|hire a )/i

const CODE_SEARCH_FALSE_POSITIVE_RE =
  /(?:找个|找一个|找一名|查找|搜索)[^，。！？,.!?\n;；:：]{0,14}(?:函数|文件|代码|配置|接口|变量|日志|报错|符号|类名|方法|bug)/i

const QA_HIRING_RE = /\b(?:qa|test(?:ing|er)?|regression|e2e|quality\s+assurance)\b|测试|回归|质检|验收/i
const FRONTEND_HIRING_RE = /\b(?:ui|ux|css|frontend|react)\b|前端/i
const RUST_SECURITY_HIRING_RE = /\b(?:rust|audio|security)\b|音频|安全/i

function extractNamedRoleFromIntent(text: string): string | null {
  const zhMatch =
    /(?:招一个|招个|招名|招位|缺一个|补一个|招募(?:一个|一名|一位)?|招聘(?:一个|一名|一位)?|雇(?:一个|一名|一位|个)?|面试(?:一个|一名|一位|个)|增补(?:一个|一名)?|需要(?:一个|一名)?|(?:请|帮我|想)?(?:找个|找一个|找一名|新建一个|新建一名|建一个|配一个|配个|请个|请一个))\s*([^，。！？,.!?\n;；:：]{2,28})/.exec(
      text,
    )
  if (zhMatch?.[1]) {
    const cleaned = zhMatch[1]
      .replace(/^(?:专门|专业|懂|负责|做)\s*/, '')
      .replace(/(?:来.*|负责.*|帮忙.*|吧|吗|呢)$/, '')
      .trim()
    if (cleaned.length >= 2 && cleaned.length <= 24) return cleaned
  }
  const enMatch =
    /(?:need|hire)\s+an?\s+(?:dedicated\s+)?([A-Za-z0-9][A-Za-z0-9 &/_-]{1,40}?)(?=\s+(?:on|for|to|who|that)\b|[.,!?;:\n]|$)/i.exec(
      text,
    )
  if (enMatch?.[1]) {
    const cleaned = enMatch[1].trim()
    if (cleaned.length >= 2) return cleaned
  }
  return null
}

function classifyHiringCandidate(
  compact: string,
  fromAssistant: boolean,
): PassiveHiringSuggestion | null {
  // INV-V44-11: Extract named role FIRST before generic keyword heuristics so named roles win immediately,
  // and NEVER copy raw assistant_message text into `roleIntent`.
  const namedRole = extractNamedRoleFromIntent(compact)
  const roleTextForDomain = namedRole ?? compact
  const safeRoleIntent = fromAssistant ? (namedRole ?? '') : compact

  if (RUST_SECURITY_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestRustTitle',
      roleIntent: safeRoleIntent || 'Rust security reviewer',
      summaryKey: 'hiring.suggestRustSummary',
      suggestedSkills: ['rust-audit', 'security-review'],
    }
  }
  if (FRONTEND_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestFrontendTitle',
      roleIntent: safeRoleIntent || 'Frontend specialist',
      summaryKey: 'hiring.suggestFrontendSummary',
      suggestedSkills: ['design-tokens', 'a11y-check'],
    }
  }
  if (QA_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestQaTitle',
      roleIntent: safeRoleIntent || 'QA regression reviewer',
      summaryKey: 'hiring.suggestQaSummary',
      suggestedSkills: ['test-matrix', 'regression-audit'],
    }
  }
  if (namedRole) {
    return {
      roleTitleKey: 'hiring.suggestCustomTitle',
      customTitle: namedRole,
      roleIntent: safeRoleIntent || namedRole,
      summaryKey: 'hiring.suggestCustomSummary',
      customSummary: fromAssistant ? namedRole : compact,
      suggestedSkills: [],
    }
  }
  if (fromAssistant) return null
  return {
    roleTitleKey: 'hiring.suggestCustomTitle',
    customTitle: null,
    roleIntent: compact,
    summaryKey: 'hiring.suggestCustomSummary',
    customSummary: compact,
    suggestedSkills: [],
  }
}

export function detectPassiveHiringSuggestion(entries: readonly TimelineEntry[]): PassiveHiringSuggestion | null {
  if (entries.length === 0) return null
  const recent = entries.slice(-6)
  // Pass 1 (priority): scan `user_message` entries first so user intent always beats assistant prose.
  for (let i = recent.length - 1; i >= 0; i -= 1) {
    const entry = recent[i]
    if (entry.kind.kind !== 'user_message') continue
    const text = entry.kind.text.trim()
    if (!text || CODE_SEARCH_FALSE_POSITIVE_RE.test(text) || !HIRING_GAP_RE.test(text)) continue
    const compact = text.replace(/\s+/g, ' ').slice(0, 180)
    const matched = classifyHiringCandidate(compact, false)
    if (matched) return { ...matched, sourceSeq: entry.seq }
  }
  // Pass 2 (fallback): inspect `assistant_message` ONLY if no user message triggered, and NEVER leak raw assistant reply into `roleIntent`.
  for (let i = recent.length - 1; i >= 0; i -= 1) {
    const entry = recent[i]
    if (entry.kind.kind !== 'assistant_message') continue
    const text = entry.kind.text.trim()
    if (!text || CODE_SEARCH_FALSE_POSITIVE_RE.test(text) || !HIRING_GAP_RE.test(text)) continue
    const compact = text.replace(/\s+/g, ' ').slice(0, 180)
    const matched = classifyHiringCandidate(compact, true)
    if (matched) return { ...matched, sourceSeq: entry.seq }
  }
  return null
}

export function isHiringDraftUnfinished(state: string | null | undefined): boolean {
  return state === 'drafting' || state === 'pre_studying' || state === 'interviewing' || state === 'peer_reviewing'
}
