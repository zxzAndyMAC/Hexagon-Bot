// Types and pure stream-event reducer for Wave 3.5 Hiring & Speech slice (keeps hiringSlice.ts <= 520L).
import type {
  BackendId,
  Bot,
  BotId,
  CandidateRejectTag,
  CapabilityOverride,
  DoubaoTtsResourceId,
  FallbackChainId,
  GroupId,
  HiringCancelReason,
  HiringSessionView,
  HiringStreamEvent,
  PersonaOverlay,
  SafeU64,
  SpeechConfigPatch,
  SpeechConfigView,
  SpeechCredentialProvider,
  SpeechDiagnosticCode,
  SpeechRouteProbeResult,
  SpeechRouteTestKind,
  TtsEngineId,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import type { VoiceTtsStateEvent } from '@/transport'

export type HiringTtsPhase =
  | 'idle'
  | 'synthesizing'
  | 'playing'
  | 'interrupted'
  | 'fallback_local'
  | 'error'

export interface HiringTtsUiState {
  phase: HiringTtsPhase
  utteranceSeq: SafeU64
  terminalUtteranceSeq: SafeU64
  speaking: boolean
  bufferedMs: number
  engine: TtsEngineId | null
  diagnosticCode: SpeechDiagnosticCode | null
  message: string | null
}

export interface HiringEntryContext {
  roleIntent?: string
  roleTitle?: string
  sourceSessionId?: string | null
  sourceSeq?: number | null
  source?: 'passive_suggestion' | 'manual'
  workspaceScopeId?: WorkspaceScopeId | null
  targetGroupId?: GroupId | null
}

export const INITIAL_HIRING_TTS_STATE: HiringTtsUiState = {
  phase: 'idle',
  utteranceSeq: 0,
  terminalUtteranceSeq: 0,
  speaking: false,
  bufferedMs: 0,
  engine: null,
  diagnosticCode: null,
  message: null,
}

export function makeInitialHiringSliceData() {
  return {
    hiringSession: null as HiringSessionView | null,
    hiringLoading: false,
    hiringSubmitting: false,
    hiringPreStudyStep: null as string | null,
    hiringStreamingText: '',
    hiringStreamingTurnId: null as string | null,
    hiringError: null as string | null,
    hiringPeerReviewOpen: false,
    hiringPeerReviewLoading: false,
    hiringDraftBannerDismissed: false,
    hiringLastOfferedBot: null as Bot | null,
    hiringEntryContext: null as HiringEntryContext | null,
    hiringSourceSuggestionKey: null as string | null,
    hiringTtsState: { ...INITIAL_HIRING_TTS_STATE },
    speechConfig: null as SpeechConfigView | null,
    speechConfigLoading: false,
    speechConfigSaving: false,
    speechEnrollingProvider: null as SpeechCredentialProvider | null,
    speechRouteTestLoading: false,
    speechRouteTestResult: null as SpeechRouteProbeResult | null,
    dismissedHiringSuggestionsBySession: {} as Record<string, boolean>,
  }
}

export interface HiringSlice {
  hiringSession: HiringSessionView | null
  hiringLoading: boolean
  hiringSubmitting: boolean
  hiringPreStudyStep: string | null
  hiringStreamingText: string
  hiringStreamingTurnId: string | null
  hiringError: string | null
  hiringPeerReviewOpen: boolean
  hiringPeerReviewLoading: boolean
  hiringDraftBannerDismissed: boolean
  hiringLastOfferedBot: Bot | null
  hiringEntryContext: HiringEntryContext | null
  hiringSourceSuggestionKey: string | null
  hiringTtsState: HiringTtsUiState
  speechConfig: SpeechConfigView | null
  speechConfigLoading: boolean
  speechConfigSaving: boolean
  speechEnrollingProvider: SpeechCredentialProvider | null
  speechRouteTestLoading: boolean
  speechRouteTestResult: SpeechRouteProbeResult | null
  dismissedHiringSuggestionsBySession: Record<string, boolean>

  refreshActiveHiringSession: () => Promise<HiringSessionView | null>
  openHiringWithContext: (ctx?: HiringEntryContext | null) => void
  clearHiringEntryContext: () => void
  clearHiringLastOfferedBot: () => void
  dismissHiringDraftBanner: () => void
  dismissHiringSuggestion: (sessionId: string) => void
  startHiringSession: (args: {
    roleIntent: string
    workspaceScopeId?: WorkspaceScopeId | null
    targetGroupId?: GroupId | null
    preferredBackendId?: BackendId | null
  }) => Promise<HiringSessionView | null>
  replaceHiringSession: (args: {
    roleIntent: string
    workspaceScopeId?: WorkspaceScopeId | null
    targetGroupId?: GroupId | null
    preferredBackendId?: BackendId | null
  }) => Promise<HiringSessionView | null>
  sendHiringInterviewTurn: (args: {
    text: string
    voiceAudioToken?: string | null
    speakReply?: boolean
  }) => Promise<boolean>
  swapHiringCandidate: (args: {
    negativeTags?: CandidateRejectTag[]
    note?: string | null
  }) => Promise<HiringSessionView | null>
  requestHiringPeerReview: (args: {
    reviewerBotIds: BotId[]
    focusQuestion?: string | null
  }) => Promise<boolean>
  extendHiringOffer: (args: {
    displayName?: string | null
    workSoulOverride?: string | null
    persona?: PersonaOverlay | null
    targetGroupId?: GroupId | null
    fallbackChainId?: FallbackChainId | null
    capabilityOverrides?: CapabilityOverride[]
    importInterviewSummary?: boolean
    commandId?: string
  }) => Promise<Bot | null>
  cancelHiringSession: (reason?: HiringCancelReason) => Promise<boolean>
  updateBotPersona: (args: {
    botId: BotId
    expectedPersonaRev?: SafeU64 | null
    persona: PersonaOverlay | null
  }) => Promise<Bot | null>
  triggerHiringBargeIn: () => Promise<boolean>
  setHiringPeerReviewOpen: (open: boolean) => void
  clearHiringTtsError: () => void

  refreshSpeechConfig: () => Promise<SpeechConfigView | null>
  enrollSpeechCredential: (provider: SpeechCredentialProvider) => Promise<string | null>
  saveSpeechConfig: (patch: SpeechConfigPatch, receiptId?: string | null) => Promise<SpeechConfigView | null>
  testSpeechRoute: (args: {
    kind: SpeechRouteTestKind
    ttsResourceId?: DoubaoTtsResourceId | null
    speakerId?: string | null
  }) => Promise<SpeechRouteProbeResult | null>
  cancelVoiceSynthesis: (sessionId: string, utteranceSeq: SafeU64) => Promise<void>
  resetHiringTransient: () => Promise<void>
}

const ACTIVE_TTS_PHASES = new Set<HiringTtsPhase>(['synthesizing', 'playing', 'fallback_local'])

export function shouldAcceptTtsEvent(
  prev: HiringTtsUiState,
  incomingSeq: SafeU64,
  nextPhase: HiringTtsPhase,
): boolean {
  if (incomingSeq < prev.utteranceSeq) return false
  if (
    incomingSeq === prev.utteranceSeq &&
    (prev.phase === 'interrupted' || prev.terminalUtteranceSeq >= incomingSeq) &&
    ACTIVE_TTS_PHASES.has(nextPhase)
  ) {
    return false
  }
  return true
}

export function reduceBargeInTtsState(prev: HiringTtsUiState): HiringTtsUiState {
  if (!shouldAcceptTtsEvent(prev, prev.utteranceSeq, 'interrupted')) return prev
  return {
    ...prev,
    phase: 'interrupted',
    terminalUtteranceSeq: Math.max(prev.terminalUtteranceSeq, prev.utteranceSeq),
    speaking: false,
    bufferedMs: 0,
  }
}

export function reduceTurnAcceptedTtsState(
  prev: HiringTtsUiState,
  utteranceSeq: SafeU64,
): HiringTtsUiState {
  if (!shouldAcceptTtsEvent(prev, utteranceSeq, 'synthesizing')) return prev
  if (utteranceSeq === prev.utteranceSeq && (prev.phase === 'playing' || prev.phase === 'fallback_local')) {
    return prev
  }
  return {
    ...prev,
    phase: 'synthesizing',
    utteranceSeq,
    speaking: false,
    bufferedMs: 0,
    diagnosticCode: null,
    message: null,
  }
}

export function reduceVoiceTtsStateEvent(
  prev: HiringTtsUiState,
  ev: VoiceTtsStateEvent,
): HiringTtsUiState {
  const nextPhase: HiringTtsPhase = ev.state === 'completed' ? 'idle' : ev.state
  if (!shouldAcceptTtsEvent(prev, ev.utterance_seq, nextPhase)) return prev
  const isTerminal = ev.state === 'interrupted' || ev.state === 'completed'
  return {
    ...prev,
    phase: nextPhase,
    utteranceSeq: ev.utterance_seq,
    terminalUtteranceSeq: isTerminal
      ? Math.max(prev.terminalUtteranceSeq, ev.utterance_seq)
      : prev.terminalUtteranceSeq,
    speaking: ev.speaking,
    bufferedMs: ev.buffered_ms,
    diagnosticCode: ev.diagnostic_code ?? null,
    message: ev.state === 'error' ? (prev.message ?? ev.diagnostic_code ?? 'error') : null,
  }
}

export function reduceHiringStreamEvent(
  state: Pick<
    HiringSlice,
    | 'hiringSession'
    | 'hiringPreStudyStep'
    | 'hiringStreamingText'
    | 'hiringStreamingTurnId'
    | 'hiringPeerReviewLoading'
    | 'hiringError'
    | 'hiringTtsState'
  >,
  event: HiringStreamEvent,
): Partial<HiringSlice> | null {
  const cur = state.hiringSession
  if (!cur || cur.hiring_id !== event.hiring_id) return null

  switch (event.kind) {
    case 'pre_study_progress':
      return {
        hiringSession: { ...cur, state: 'pre_studying', prestudy_status: event.status },
        hiringPreStudyStep: event.step_label,
      }
    case 'pre_study_finished':
      return {
        hiringSession: {
          ...cur,
          prestudy_status: event.status,
          prestudy_summary: event.summary ?? cur.prestudy_summary ?? null,
        },
        hiringPreStudyStep: null,
      }
    case 'candidate_ready':
      return {
        hiringSession: {
          ...cur,
          state: 'interviewing',
          current_candidate: event.candidate,
        },
        hiringPreStudyStep: null,
      }
    case 'interview_delta':
      return {
        hiringStreamingTurnId: event.turn_id,
        hiringStreamingText:
          state.hiringStreamingTurnId === event.turn_id
            ? `${state.hiringStreamingText}${event.delta}`
            : event.delta,
      }
    case 'interview_done': {
      const turns = cur.interview_turns ?? []
      const exists = turns.some((m) => m.turn_id === event.turn_id)
      const nextTurns = exists
        ? turns.map((m) =>
            m.turn_id === event.turn_id ? { ...m, text: event.text, interrupted: event.interrupted } : m,
          )
        : [
            ...turns,
            {
              turn_id: event.turn_id,
              role: 'candidate',
              text: event.text,
              interrupted: event.interrupted,
              created_at_ms: Date.now(),
            },
          ]
      return {
        hiringSession: { ...cur, interview_turns: nextTurns },
        hiringStreamingText: '',
        hiringStreamingTurnId: null,
      }
    }
    case 'peer_review_verdict': {
      const existing = (cur.peer_reviews ?? []).filter((r) => r.reviewer_bot_id !== event.review.reviewer_bot_id)
      return {
        hiringSession: {
          ...cur,
          state: 'interviewing',
          peer_reviews: [...existing, event.review],
        },
        hiringPeerReviewLoading: false,
      }
    }
    case 'tts_state_changed': {
      const st = event.state
      const prev = state.hiringTtsState
      const nextPhase: HiringTtsPhase =
        st.kind === 'started' ? 'playing' : st.kind === 'completed' ? 'idle' : st.kind
      if (!shouldAcceptTtsEvent(prev, st.utterance_seq, nextPhase)) return null
      const terminalUtteranceSeq =
        st.kind === 'completed' || st.kind === 'interrupted'
          ? Math.max(prev.terminalUtteranceSeq, st.utterance_seq)
          : prev.terminalUtteranceSeq
      if (st.kind === 'started') {
        return {
          hiringTtsState: {
            phase: 'playing', utteranceSeq: st.utterance_seq, terminalUtteranceSeq,
            speaking: true, bufferedMs: 0, engine: st.engine, diagnosticCode: null, message: null,
          },
        }
      }
      if (st.kind === 'completed' || st.kind === 'interrupted') {
        return {
          hiringTtsState: {
            ...prev, phase: nextPhase, utteranceSeq: st.utterance_seq, terminalUtteranceSeq,
            speaking: false, bufferedMs: 0,
          },
        }
      }
      if (st.kind === 'fallback_local') {
        return {
          hiringTtsState: {
            ...prev, phase: 'fallback_local', utteranceSeq: st.utterance_seq, terminalUtteranceSeq,
            speaking: true, engine: 'apple_speech_synthesizer', diagnosticCode: 'local_fallback_active', message: st.reason,
          },
        }
      }
      return {
        hiringTtsState: {
          ...prev, phase: 'error', utteranceSeq: st.utterance_seq, terminalUtteranceSeq,
          speaking: false, bufferedMs: 0, diagnosticCode: st.code, message: st.message,
        },
      }
    }
    case 'session_error':
      return {
        hiringError: event.error.message,
        hiringPeerReviewLoading: false,
      }
  }
}
