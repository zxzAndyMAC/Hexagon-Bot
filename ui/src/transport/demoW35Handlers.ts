// Wave 3.5 Deterministic DemoTransport controller (D40 anti-bloat, <= 520L).
import {
  assertValidPersonaOverlay,
  containsPlaintextCredential,
  MAX_HIRING_INTERVIEW_TURNS,
  MAX_HIRING_PEER_REVIEWERS,
  MAX_HIRING_SWAPS,
  type AgentBackendStatus,
  type Bot,
  type CommandRequest,
  type CommandResponse,
  type DoubaoTtsResourceId,
  type Group,
  type HiringInterviewMessage,
  type HiringSessionView,
  type HiringStreamEvent,
  type MemoryEntry,
  type PreStudyStatus,
  type QueryRequest,
  type QueryResponse,
  type SpeechConfigView,
  type SpeechCredentialChallenge,
  type SpeechCredentialProvider,
  type SpeechRouteProbeResult,
  type StreamPayload,
  type StreamTopic,
  type TtsEngineId,
} from '@hexagon/protocol-ts'
import {
  DEFAULT_DOUBAO_ASR_RESOURCE_ID,
  DEFAULT_DOUBAO_TTS_RESOURCE_ID,
  isSpeakerCompatibleWithResource,
  normalizePersonaOverlay,
} from '@/lib/hiringHelpers'
import {
  ProtocolErrorException,
  type SpeechEnrollArgs,
  type SpeechEnrollResult,
  type VoiceBargeInInterruptAck,
  type VoiceBargeInInterruptArgs,
  type VoiceCaptureStarted,
  type VoiceTtsStateEvent,
  type VoiceTtsStateHandler,
} from './client'
import { buildDemoHiringCandidate, buildDemoPeerVerdict, makeInitialDemoSpeechConfig } from './demoW35Seed'

export interface DemoW35HostContext {
  backends: AgentBackendStatus[]
  bots: Bot[]
  groups: Group[]
  memories: MemoryEntry[]
  nextId: (prefix: string) => string
  nowMs: () => number
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  startVoiceCapture: () => Promise<VoiceCaptureStarted>
}

function err(code: ProtocolErrorException['code'], message: string, retryable = false, openEngines = false) {
  return new ProtocolErrorException({
    code,
    message,
    retryable,
    recovery_action: openEngines ? { kind: 'open_engine_center', backend_id: null } : retryable ? { kind: 'retry' } : { kind: 'none' },
  })
}

export class DemoW35Controller {
  private readonly host: DemoW35HostContext
  private activeSession: HiringSessionView | null = null
  private speechConfig: SpeechConfigView = makeInitialDemoSpeechConfig()
  private pendingChallenges = new Map<string, SpeechCredentialChallenge>()
  private enrolledReceipts = new Map<string, { provider: SpeechCredentialProvider; fingerprint: string }>()
  private offerResultsByCommandId = new Map<string, { bot: Bot; group: Group | null }>()
  private timers = new Set<ReturnType<typeof setTimeout>>()
  private ttsListeners = new Set<VoiceTtsStateHandler>()
  private seqCounter = 0
  private utteranceCounter = 0
  private activeUtteranceSeq = 0

  public stepDelayMs = 20
  public prestudyModeOverride: 'completed' | 'empty_workspace' | 'truncated' | 'unauthorized' = 'completed'
  public simulateNoReadyEngine = false
  public simulateBargeInError = false

  constructor(host: DemoW35HostContext) { this.host = host }
  public seedActiveSession(session: HiringSessionView | null): void { this.activeSession = session ? structuredClone(session) : null }
  public setSpeechConfig(config: SpeechConfigView): void { this.speechConfig = structuredClone(config) }
  public emitTtsState(event: VoiceTtsStateEvent): void { for (const fn of [...this.ttsListeners]) fn({ ...event }) }

  private schedule(fn: () => void, delayMs: number): void {
    const t = setTimeout(() => { this.timers.delete(t); fn() }, delayMs)
    this.timers.add(t)
  }
  private clearTimers(): void { for (const t of this.timers) clearTimeout(t); this.timers.clear() }
  private nextSeq(): number { this.seqCounter += 1; return this.seqCounter }
  private emitHiring(hiringId: string, event: HiringStreamEvent): void {
    this.host.emit((topic) => topic.kind === 'hiring' && topic.hiring_id === hiringId, { channel: 'hiring_event', event })
  }
  private hasReadyBackend(): boolean { return !this.simulateNoReadyEngine && this.host.backends.some((b) => b.ui_status.primary === 'ready') }
  private hasStoredKey(provider: SpeechCredentialProvider): boolean {
    return this.speechConfig.stt_provider_key_states?.some((e) => e.provider === provider && e.key_state.kind === 'stored') ?? false
  }
  private isSpeechRouteConfigured(): boolean {
    const engine = this.speechConfig.tts_engine
    if (!engine) return false
    if (engine === 'apple_speech_synthesizer') return true
    if (engine === 'doubao_tts3') return this.hasStoredKey('doubao_speech')
    if (engine === 'open_ai_tts') return this.hasStoredKey('open_ai_speech')
    return engine === 'eleven_labs' && this.hasStoredKey('eleven_labs')
  }

  private makeCandidate(ordinal: number, roleIntent: string, negativeTags: HiringSessionView['negative_tags'] = []) {
    return buildDemoHiringCandidate({
      candidateId: this.host.nextId('cand'),
      ordinal,
      roleIntent,
      negativeTags,
      backends: this.host.backends,
      ttsEngine: this.speechConfig.tts_engine ?? 'doubao_tts3',
      resourceId: this.speechConfig.doubao_config?.tts_resource_id ?? DEFAULT_DOUBAO_TTS_RESOURCE_ID,
    })
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    if (req.op === 'get_active_hiring_session') {
      return { op: 'active_hiring_session', session: this.activeSession ? structuredClone(this.activeSession) : null }
    }
    if (req.op === 'get_speech_config') {
      return { op: 'speech_config', config: structuredClone(this.speechConfig) }
    }
    return null
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    switch (req.op) {
      case 'start_hiring_session': return this.handleStartHiring(req)
      case 'send_interview_turn': return this.handleInterviewTurn(req)
      case 'swap_hiring_candidate': return this.handleSwapCandidate(req)
      case 'request_hiring_peer_review': return this.handlePeerReview(req)
      case 'extend_hiring_offer': return this.handleExtendOffer(req)
      case 'cancel_hiring_session': return this.handleCancelHiring(req)
      case 'update_bot_persona': return this.handleUpdatePersona(req)
      case 'prepare_speech_credential': return this.handlePrepareSpeechCredential(req)
      case 'save_speech_config': return this.handleSaveSpeechConfig(req)
      case 'test_speech_route': return this.handleTestSpeechRoute(req)
      case 'cancel_voice_synthesis': return this.handleCancelSynthesis(req)
      case 'delete_speech_credential': return this.handleDeleteSpeechCredential(req)
      default: return null
    }
  }

  private handleStartHiring(req: Extract<CommandRequest, { op: 'start_hiring_session' }>): CommandResponse {
    if (!req.role_intent.trim()) throw err('validation_failed', 'Role intent must not be empty')
    if (containsPlaintextCredential(req.role_intent)) throw err('validation_failed', 'Role intent must not contain plaintext credentials')
    if (!this.hasReadyBackend()) throw err('backend_unavailable', 'No configured AI engine is currently ready', false, true)
    this.clearTimers()
    const now = this.host.nowMs()
    const hiringId = this.host.nextId('hire')
    if (!req.workspace_scope_id) {
      const cand = this.makeCandidate(1, req.role_intent)
      const session: HiringSessionView = {
        hiring_id: hiringId,
        state: 'interviewing',
        role_intent: req.role_intent.trim(),
        workspace_scope_id: null,
        target_group_id: req.target_group_id ?? null,
        prestudy_status: { kind: 'skipped_no_workspace' },
        prestudy_summary: null,
        current_candidate: cand,
        interview_turns: [{ turn_id: this.host.nextId('hturn'), role: 'candidate', text: `Hello, I am ${cand.display_name}. Ready to discuss architecture and edge cases.`, interrupted: false, created_at_ms: now }],
        peer_reviews: [],
        swap_count: 0,
        max_swaps: MAX_HIRING_SWAPS,
        negative_tags: [],
        offer_bot_id: null,
        created_at_ms: now,
        updated_at_ms: now,
        expires_at_ms: now + 86_400_000,
      }
      this.activeSession = session
      return { op: 'hiring_session_updated', session: structuredClone(session) }
    }
    const session: HiringSessionView = {
      hiring_id: hiringId,
      state: 'pre_studying',
      role_intent: req.role_intent.trim(),
      workspace_scope_id: req.workspace_scope_id,
      target_group_id: req.target_group_id ?? null,
      prestudy_status: { kind: 'running', scanned_files: 4, elapsed_ms: 350 },
      prestudy_summary: null,
      current_candidate: null,
      interview_turns: [],
      peer_reviews: [],
      swap_count: 0,
      max_swaps: MAX_HIRING_SWAPS,
      negative_tags: [],
      offer_bot_id: null,
      created_at_ms: now,
      updated_at_ms: now,
      expires_at_ms: now + 86_400_000,
    }
    this.activeSession = session
    const delay = Math.max(5, this.stepDelayMs)
    this.schedule(() => {
      if (this.activeSession?.hiring_id !== hiringId || this.activeSession.state !== 'pre_studying') return
      const status: PreStudyStatus = { kind: 'running', scanned_files: 18, elapsed_ms: 1420 }
      this.activeSession.prestudy_status = status
      this.emitHiring(hiringId, { kind: 'pre_study_progress', hiring_id: hiringId, seq: this.nextSeq(), status, step_label: 'Read Cargo.toml, ui/src/store.ts' })
    }, delay)
    this.schedule(() => {
      if (this.activeSession?.hiring_id !== hiringId || this.activeSession.state !== 'pre_studying') return
      const mode = this.prestudyModeOverride
      if (mode === 'unauthorized') {
        this.activeSession.prestudy_status = { kind: 'unauthorized' }
        this.emitHiring(hiringId, { kind: 'pre_study_finished', hiring_id: hiringId, seq: this.nextSeq(), status: { kind: 'unauthorized' }, summary: null })
        return
      }
      const status: PreStudyStatus =
        mode === 'empty_workspace' ? { kind: 'empty_workspace' }
          : mode === 'truncated' ? { kind: 'truncated', scanned: 64, total_seen: 412 }
            : { kind: 'completed', scanned_files: 24, estimated_tokens: 6840 }
      const summary =
        mode === 'empty_workspace' ? 'Workspace is empty; proceeding with general role criteria.'
          : mode === 'truncated' ? 'Large repository capped at 64 core files (16K token budget).'
            : 'Read-only study completed across workspace crates and UI modules.'
      const cand = this.makeCandidate(1, this.activeSession.role_intent)
      this.activeSession.prestudy_status = status
      this.activeSession.prestudy_summary = summary
      this.activeSession.state = 'interviewing'
      this.activeSession.current_candidate = cand
      this.activeSession.interview_turns = [{ turn_id: this.host.nextId('hturn'), role: 'candidate', text: `Hi, I am ${cand.display_name}. I reviewed the repository read-only and am ready for your questions.`, interrupted: false, created_at_ms: this.host.nowMs() }]
      this.emitHiring(hiringId, { kind: 'pre_study_finished', hiring_id: hiringId, seq: this.nextSeq(), status, summary })
      this.emitHiring(hiringId, { kind: 'candidate_ready', hiring_id: hiringId, seq: this.nextSeq(), candidate: structuredClone(cand) })
    }, delay * 2)
    return { op: 'hiring_session_updated', session: structuredClone(session) }
  }

  private handleInterviewTurn(req: Extract<CommandRequest, { op: 'send_interview_turn' }>): CommandResponse {
    if (!this.activeSession || this.activeSession.hiring_id !== req.hiring_id) throw err('not_found', 'Hiring session not found')
    const turns = this.activeSession.interview_turns ?? []
    if (turns.length >= MAX_HIRING_INTERVIEW_TURNS) throw err('quota_exhausted', `Interview turn limit (${MAX_HIRING_INTERVIEW_TURNS}) reached`)
    const now = this.host.nowMs()
    const replyTurnId = this.host.nextId('hturn')
    this.utteranceCounter += 1
    const utteranceSeq = this.utteranceCounter
    this.activeUtteranceSeq = utteranceSeq
    const userMsg: HiringInterviewMessage = { turn_id: this.host.nextId('hturn'), role: 'user', text: req.text, interrupted: false, created_at_ms: now }
    this.activeSession.interview_turns = [...turns, userMsg]
    this.activeSession.updated_at_ms = now
    const candName = this.activeSession.current_candidate?.display_name ?? 'Candidate'
    const calm = Boolean(this.activeSession.current_candidate?.persona?.calm_mode)
    const replyText = calm
      ? `[${candName}] Concrete approach for "${req.text.slice(0, 64)}": enforce invariants, deterministic teardown, and bounded frames.`
      : `[${candName}] Great question on "${req.text.slice(0, 64)}". I would isolate boundaries first and verify zero leaks on cleanup.`
    const delay = Math.max(5, this.stepDelayMs)
    const hiringId = req.hiring_id
    const speak = Boolean(req.speak_reply)
    const ttsEngine: TtsEngineId = this.speechConfig.tts_engine ?? 'doubao_tts3'
    const cloudReady = this.isSpeechRouteConfigured()

    this.schedule(() => {
      if (this.activeSession?.hiring_id !== hiringId) return
      this.emitHiring(hiringId, { kind: 'interview_delta', hiring_id: hiringId, seq: this.nextSeq(), turn_id: replyTurnId, delta: replyText.slice(0, Math.ceil(replyText.length / 2)) })
      if (!speak) return
      if (!cloudReady && this.speechConfig.allow_local_tts_fallback) {
        this.emitHiring(hiringId, { kind: 'tts_state_changed', hiring_id: hiringId, seq: this.nextSeq(), state: { kind: 'fallback_local', utterance_seq: utteranceSeq, reason: 'Cloud speech key missing; using local Apple speech fallback.', fallback_text: replyText } })
        this.emitTtsState({ session_id: hiringId, utterance_seq: utteranceSeq, state: 'fallback_local', speaking: true, buffered_ms: 240, diagnostic_code: 'local_fallback_active' })
      } else if (cloudReady) {
        this.emitHiring(hiringId, { kind: 'tts_state_changed', hiring_id: hiringId, seq: this.nextSeq(), state: { kind: 'started', utterance_seq: utteranceSeq, engine: ttsEngine } })
        this.emitTtsState({ session_id: hiringId, utterance_seq: utteranceSeq, state: 'playing', speaking: true, buffered_ms: 320, diagnostic_code: null })
      }
    }, delay)

    this.schedule(() => {
      if (this.activeSession?.hiring_id !== hiringId) return
      const interrupted = this.activeUtteranceSeq !== utteranceSeq
      this.activeSession.interview_turns = [...(this.activeSession.interview_turns ?? []), { turn_id: replyTurnId, role: 'candidate', text: replyText, interrupted, created_at_ms: this.host.nowMs() }]
      this.emitHiring(hiringId, { kind: 'interview_done', hiring_id: hiringId, seq: this.nextSeq(), turn_id: replyTurnId, text: replyText, interrupted })
    }, delay * 2)

    return { op: 'interview_turn_accepted', hiring_id: hiringId, turn_id: replyTurnId, utterance_seq: utteranceSeq }
  }

  private handleSwapCandidate(req: Extract<CommandRequest, { op: 'swap_hiring_candidate' }>): CommandResponse {
    if (!this.activeSession || this.activeSession.hiring_id !== req.hiring_id) throw err('not_found', 'Hiring session not found')
    if (this.activeSession.swap_count >= MAX_HIRING_SWAPS) throw err('quota_exhausted', `Maximum candidate swaps (${MAX_HIRING_SWAPS}) reached`)
    const nextSwap = this.activeSession.swap_count + 1
    const mergedTags = Array.from(new Set([...(this.activeSession.negative_tags ?? []), ...(req.negative_tags ?? [])]))
    const cand = this.makeCandidate(nextSwap + 1, this.activeSession.role_intent, mergedTags)
    const now = this.host.nowMs()
    this.activeSession.swap_count = nextSwap
    this.activeSession.negative_tags = mergedTags
    this.activeSession.current_candidate = cand
    this.activeSession.peer_reviews = []
    this.activeSession.state = 'interviewing'
    this.activeSession.interview_turns = [{ turn_id: this.host.nextId('hturn'), role: 'candidate', text: `Hello, I am ${cand.display_name}. Reusing the project capsule with your feedback${req.note ? ` ("${req.note}")` : ''}.`, interrupted: false, created_at_ms: now }]
    this.activeSession.updated_at_ms = now
    return { op: 'hiring_session_updated', session: structuredClone(this.activeSession) }
  }

  private handlePeerReview(req: Extract<CommandRequest, { op: 'request_hiring_peer_review' }>): CommandResponse {
    if (!this.activeSession || this.activeSession.hiring_id !== req.hiring_id) throw err('not_found', 'Hiring session not found')
    const reviewers = req.reviewer_bot_ids.slice(0, MAX_HIRING_PEER_REVIEWERS).map((id) => this.host.bots.find((b) => b.bot_id === id)).filter((b): b is Bot => Boolean(b))
    if (reviewers.length === 0) throw err('validation_failed', 'No eligible veteran bots available in this group for peer review')
    this.activeSession.state = 'peer_reviewing'
    const hiringId = req.hiring_id
    const delay = Math.max(5, this.stepDelayMs)
    reviewers.forEach((bot, idx) => {
      this.schedule(() => {
        if (this.activeSession?.hiring_id !== hiringId) return
        const verdict = buildDemoPeerVerdict(bot.bot_id, bot.display_name, idx, this.host.nowMs())
        this.activeSession.peer_reviews = [...(this.activeSession.peer_reviews ?? []).filter((r) => r.reviewer_bot_id !== bot.bot_id), verdict]
        if (idx === reviewers.length - 1) this.activeSession.state = 'interviewing'
        this.emitHiring(hiringId, { kind: 'peer_review_verdict', hiring_id: hiringId, seq: this.nextSeq(), review: structuredClone(verdict) })
      }, delay * (idx + 1))
    })
    return { op: 'hiring_peer_review_started', hiring_id: hiringId, reviewer_count: reviewers.length }
  }

  private handleExtendOffer(req: Extract<CommandRequest, { op: 'extend_hiring_offer' }>): CommandResponse {
    const cached = this.offerResultsByCommandId.get(req.command_id)
    if (cached) return { op: 'hiring_offer_accepted', bot: structuredClone(cached.bot), group: cached.group ? structuredClone(cached.group) : null }
    if (!this.activeSession || this.activeSession.hiring_id !== req.hiring_id || !this.activeSession.current_candidate) throw err('not_found', 'No active candidate to extend an offer to')
    if (req.persona) assertValidPersonaOverlay(req.persona, 'extend_hiring_offer.persona')
    const cand = this.activeSession.current_candidate
    const now = this.host.nowMs()
    const botId = this.host.nextId('bot')
    const soulMd = req.work_soul_override?.trim() || cand.work_soul_markdown
    const bot: Bot = {
      bot_id: botId,
      display_name: (req.display_name?.trim() || cand.display_name).slice(0, 64),
      color_token: cand.color_token,
      soul: { markdown: soulMd, estimated_tokens: Math.max(1, Math.ceil(soulMd.length / 4)), soul_rev: 1, updated_at_ms: now },
      persona: req.persona !== undefined ? (req.persona ? normalizePersonaOverlay({ ...req.persona, persona_rev: 1 }) : null) : cand.persona ?? null,
      fallback_chain_id: req.fallback_chain_id ?? 'chain-default',
      default_workspace_id: this.activeSession.workspace_scope_id ?? null,
      tool_permissions: { kind: 'standard_workspace' },
      capability_overrides: req.capability_overrides ?? [],
      created_at_ms: now,
      updated_at_ms: now,
    }
    this.host.bots.push(bot)
    let updatedGroup: Group | null = null
    const targetGroupId = req.target_group_id ?? this.activeSession.target_group_id ?? null
    if (targetGroupId) {
      const grp = this.host.groups.find((g) => g.group_id === targetGroupId)
      if (grp) {
        if (!grp.member_bot_ids.includes(botId)) { grp.member_bot_ids = [...grp.member_bot_ids, botId]; grp.updated_at_ms = now }
        updatedGroup = grp
      }
    }
    if (req.import_interview_summary) {
      this.host.memories.push({ memory_id: this.host.nextId('mem'), scope: { kind: 'bot_experience', bot_id: botId }, kind: 'convention', source: 'auto_distilled', content: `Hiring interview summary for ${bot.display_name}: ${this.activeSession.role_intent}`, pinned: false, confidence: null, created_at_ms: now, updated_at_ms: now })
    }
    this.offerResultsByCommandId.set(req.command_id, { bot: structuredClone(bot), group: updatedGroup ? structuredClone(updatedGroup) : null })
    this.clearTimers()
    this.activeSession = null
    return { op: 'hiring_offer_accepted', bot: structuredClone(bot), group: updatedGroup ? structuredClone(updatedGroup) : null }
  }

  private handleCancelHiring(req: Extract<CommandRequest, { op: 'cancel_hiring_session' }>): CommandResponse {
    this.clearTimers()
    if (this.activeSession?.hiring_id === req.hiring_id) this.activeSession = null
    this.emitTtsState({ session_id: req.hiring_id, utterance_seq: this.activeUtteranceSeq, state: 'idle', speaking: false, buffered_ms: 0, diagnostic_code: null })
    return { op: 'hiring_session_closed', hiring_id: req.hiring_id, reason: req.reason }
  }

  private handleUpdatePersona(req: Extract<CommandRequest, { op: 'update_bot_persona' }>): CommandResponse {
    const bot = this.host.bots.find((b) => b.bot_id === req.bot_id)
    if (!bot) throw err('not_found', `Bot not found: ${req.bot_id}`)
    const currentRev = bot.persona?.persona_rev ?? 0
    if (req.expected_persona_rev !== undefined && req.expected_persona_rev !== null && req.expected_persona_rev !== currentRev) {
      throw err('conflict', `Persona revision conflict (expected ${req.expected_persona_rev}, actual ${currentRev})`, true)
    }
    if (req.persona) {
      assertValidPersonaOverlay(req.persona, 'update_bot_persona.persona')
      bot.persona = normalizePersonaOverlay({ ...req.persona, persona_rev: currentRev + 1 })
    } else {
      bot.persona = null
    }
    bot.updated_at_ms = this.host.nowMs()
    return { op: 'bot_updated', bot: structuredClone(bot) }
  }

  private handlePrepareSpeechCredential(req: Extract<CommandRequest, { op: 'prepare_speech_credential' }>): CommandResponse {
    const challenge: SpeechCredentialChallenge = {
      challenge_id: this.host.nextId('spch'),
      credential_receipt_id: this.host.nextId('rcpt'),
      provider: req.provider,
      keychain_service: 'dev.hexagon.daemon',
      expires_at_ms: this.host.nowMs() + 300_000,
    }
    this.pendingChallenges.set(challenge.challenge_id, challenge)
    return { op: 'speech_credential_prepared', challenge }
  }

  private handleSaveSpeechConfig(req: Extract<CommandRequest, { op: 'save_speech_config' }>): CommandResponse {
    if (req.receipt_id) {
      const enrolled = this.enrolledReceipts.get(req.receipt_id)
      if (enrolled) {
        const entries = [...(this.speechConfig.stt_provider_key_states ?? [])]
        const idx = entries.findIndex((e) => e.provider === enrolled.provider)
        const nextEntry = { provider: enrolled.provider, key_state: { kind: 'stored' as const, fingerprint_redacted: enrolled.fingerprint } }
        if (idx >= 0) entries[idx] = nextEntry
        else entries.push(nextEntry)
        this.speechConfig.stt_provider_key_states = entries
        this.enrolledReceipts.delete(req.receipt_id)
      }
    }
    if (req.patch.tts_engine !== undefined) this.speechConfig.tts_engine = req.patch.tts_engine
    if (req.patch.doubao_config != null) {
      const merged = { ...this.speechConfig.doubao_config, ...req.patch.doubao_config }
      if (!merged.asr_resource_id?.trim()) merged.asr_resource_id = DEFAULT_DOUBAO_ASR_RESOURCE_ID
      this.speechConfig.doubao_config = merged
    }
    if (req.patch.allow_local_tts_fallback != null) this.speechConfig.allow_local_tts_fallback = req.patch.allow_local_tts_fallback
    return { op: 'speech_config_saved', config: structuredClone(this.speechConfig) }
  }

  private handleTestSpeechRoute(req: Extract<CommandRequest, { op: 'test_speech_route' }>): CommandResponse {
    const resourceId: DoubaoTtsResourceId = req.tts_resource_id ?? this.speechConfig.doubao_config?.tts_resource_id ?? DEFAULT_DOUBAO_TTS_RESOURCE_ID
    const speakerId = req.speaker_id ?? this.speechConfig.doubao_config?.default_speaker_id ?? ''
    const engine = this.speechConfig.tts_engine ?? 'doubao_tts3'
    let result: SpeechRouteProbeResult
    if (req.kind === 'tts' && engine === 'apple_speech_synthesizer') {
      result = { kind: 'tts', ok: true, diagnostic_code: 'local_fallback_active', latency_ms: 42, summary: 'Local Apple SpeechSynthesizer ready (0 B offline fallback).' }
    } else if (req.kind === 'tts' && engine === 'doubao_tts3' && !isSpeakerCompatibleWithResource(resourceId, speakerId)) {
      result = { kind: 'tts', ok: false, diagnostic_code: 'resource_speaker_mismatch', latency_ms: 185, summary: `Speaker "${speakerId}" does not match resource "${resourceId}".` }
    } else if (!this.isSpeechRouteConfigured()) {
      result = { kind: req.kind, ok: false, diagnostic_code: 'missing_credential', latency_ms: 12, summary: 'No speech provider credential enrolled in Keychain.' }
    } else {
      result = { kind: req.kind, ok: true, diagnostic_code: 'ok', latency_ms: 210, summary: 'Speech route verified successfully.' }
    }
    return { op: 'speech_route_tested', result }
  }

  private handleCancelSynthesis(req: Extract<CommandRequest, { op: 'cancel_voice_synthesis' }>): CommandResponse {
    this.activeUtteranceSeq = Math.max(this.activeUtteranceSeq + 1, req.utterance_seq + 1)
    this.emitTtsState({ session_id: req.session_id, utterance_seq: req.utterance_seq, state: 'interrupted', speaking: false, buffered_ms: 0, diagnostic_code: null })
    if (this.activeSession?.hiring_id === req.session_id) {
      this.emitHiring(req.session_id, { kind: 'tts_state_changed', hiring_id: req.session_id, seq: this.nextSeq(), state: { kind: 'interrupted', utterance_seq: req.utterance_seq } })
    }
    return { op: 'voice_synthesis_cancelled', session_id: req.session_id, utterance_seq: req.utterance_seq }
  }

  private handleDeleteSpeechCredential(req: Extract<CommandRequest, { op: 'delete_speech_credential' }>): CommandResponse {
    const entries = [...(this.speechConfig.stt_provider_key_states ?? [])]
    const idx = entries.findIndex((e) => e.provider === req.provider)
    const clearedEntry = { provider: req.provider, key_state: { kind: 'missing' as const } }
    if (idx >= 0) entries[idx] = clearedEntry
    else entries.push(clearedEntry)
    this.speechConfig.stt_provider_key_states = entries
    for (const [challengeId, ch] of this.pendingChallenges) {
      if (ch.provider === req.provider) this.pendingChallenges.delete(challengeId)
    }
    for (const [receiptId, rec] of this.enrolledReceipts) {
      if (rec.provider === req.provider) this.enrolledReceipts.delete(receiptId)
    }
    return { op: 'speech_credential_deleted', config: structuredClone(this.speechConfig) }
  }

  async startInterviewVoiceCapture(): Promise<VoiceCaptureStarted> { return this.host.startVoiceCapture() }

  async bargeInInterruptVoice(args: VoiceBargeInInterruptArgs): Promise<VoiceBargeInInterruptAck> {
    if (this.simulateBargeInError) throw err('internal', 'Barge-in interrupt conflict on audio device', true)
    this.activeUtteranceSeq = Math.max(this.activeUtteranceSeq + 1, args.utteranceSeq + 1)
    this.emitTtsState({ session_id: args.sessionId, utterance_seq: args.utteranceSeq, state: 'interrupted', speaking: false, buffered_ms: 0, diagnostic_code: null })
    return { interrupted: true, session_id: args.sessionId, utterance_seq: args.utteranceSeq }
  }

  async subscribeVoiceTtsState(handler: VoiceTtsStateHandler): Promise<() => void> {
    this.ttsListeners.add(handler)
    return () => { this.ttsListeners.delete(handler) }
  }

  async enrollSpeechCredential(args: SpeechEnrollArgs): Promise<SpeechEnrollResult> {
    const challenge = this.pendingChallenges.get(args.challengeId)
    if (!challenge || challenge.provider !== args.provider) throw err('unauthorized', 'Speech credential enrollment challenge expired or invalid')
    this.pendingChallenges.delete(args.challengeId)
    const suffix = challenge.credential_receipt_id.replace(/[^a-f0-9]/gi, '').padEnd(12, 'a').slice(0, 12).toLowerCase()
    const fingerprint = `ref-${suffix}`
    this.enrolledReceipts.set(challenge.credential_receipt_id, { provider: args.provider, fingerprint })
    return { credential_receipt_id: challenge.credential_receipt_id, provider: args.provider, fingerprint_redacted: fingerprint }
  }

  dispose(): void { this.clearTimers(); this.ttsListeners.clear() }
}
