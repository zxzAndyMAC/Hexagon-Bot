// Pure seed data & candidate builders for Wave 3.5 DemoTransport (keeps demoW35Handlers.ts <= 520L).
import type {
  AgentBackendStatus,
  CandidateRejectTag,
  DoubaoTtsResourceId,
  HiringCandidateProfile,
  HiringPeerReviewEntry,
  SpeechConfigView,
  TtsEngineId,
} from '@hexagon/protocol-ts'
import {
  DEFAULT_DOUBAO_ASR_RESOURCE_ID,
  DEFAULT_DOUBAO_SPEAKER_ID,
  DEFAULT_DOUBAO_TTS_RESOURCE_ID,
  DOUBAO_TTS_RESOURCE_CATALOG,
} from '@/lib/hiringHelpers'

interface CandidateSeed {
  display_name: string
  color_token: string
  work_soul_summary: string
  work_soul_markdown: string
  style_markdown: string
  recommended_skills: string[]
  recommended_mcp_servers: string[]
}

const CANDIDATE_POOL: CandidateSeed[] = [
  {
    display_name: 'Lin Che',
    color_token: 'c1',
    work_soul_summary: 'Systems & security code reviewer focused on async invariants, zero-copy I/O, and strict sandbox isolation.',
    work_soul_markdown: '# Lin Che\n\n## Responsibilities\n- Audit async concurrency, memory lifetimes, and IPC boundaries.\n- Verify zero plaintext secret leakage and deterministic failure handling.',
    style_markdown: 'Direct, calm, and structured. Uses short architectural checkpoints in conversation.',
    recommended_skills: ['security-audit', 'code-review'],
    recommended_mcp_servers: ['git-inspect'],
  },
  {
    display_name: 'Su Yan',
    color_token: 'c3',
    work_soul_summary: 'Design-systems & accessibility specialist guarding token discipline, layout stability, and keyboard navigation.',
    work_soul_markdown: '# Su Yan\n\n## Responsibilities\n- Enforce OKLCH token conservation and WCAG AA contrast.\n- Verify responsive layouts across 7 locales and modal focus traps.',
    style_markdown: 'Warm, observant, and concise. Highlights visual trade-offs clearly.',
    recommended_skills: ['design-tokens', 'a11y-audit'],
    recommended_mcp_servers: ['browser-inspect'],
  },
  {
    display_name: 'Chen Mo',
    color_token: 'c5',
    work_soul_summary: 'QA & regression strategist specializing in deterministic state-machine testing and boundary failure matrices.',
    work_soul_markdown: '# Chen Mo\n\n## Responsibilities\n- Build reproducible regression matrices covering every failure mode.\n- Eliminate flaky timers, race conditions, and state leaks.',
    style_markdown: 'Pragmatic, curious, and methodical.',
    recommended_skills: ['test-matrix', 'regression-guard'],
    recommended_mcp_servers: ['ci-runner'],
  },
]

function speakerIdForResource(resourceId: DoubaoTtsResourceId, ordinal: number): string {
  const catalogEntry =
    DOUBAO_TTS_RESOURCE_CATALOG.find((item) => item.resourceId === resourceId) ?? DOUBAO_TTS_RESOURCE_CATALOG[0]
  if (!catalogEntry || catalogEntry.speakers.length === 0) return DEFAULT_DOUBAO_SPEAKER_ID
  const idx = Math.max(0, ordinal - 1) % catalogEntry.speakers.length
  return catalogEntry.speakers[idx]?.speakerId ?? DEFAULT_DOUBAO_SPEAKER_ID
}

export function makeInitialDemoSpeechConfig(): SpeechConfigView {
  return {
    stt_provider_key_states: [
      { provider: 'doubao_speech', key_state: { kind: 'missing' } },
      { provider: 'groq_stt', key_state: { kind: 'missing' } },
      { provider: 'bailian_asr', key_state: { kind: 'missing' } },
      { provider: 'open_ai_speech', key_state: { kind: 'missing' } },
      { provider: 'eleven_labs', key_state: { kind: 'missing' } },
    ],
    tts_engine: 'doubao_tts3',
    doubao_config: {
      asr_resource_id: DEFAULT_DOUBAO_ASR_RESOURCE_ID,
      tts_resource_id: DEFAULT_DOUBAO_TTS_RESOURCE_ID,
      default_speaker_id: DEFAULT_DOUBAO_SPEAKER_ID,
      use_sse_fallback: false,
    },
    allow_local_tts_fallback: true,
  }
}

export function buildDemoHiringCandidate(args: {
  candidateId: string
  ordinal: number
  roleIntent: string
  negativeTags?: CandidateRejectTag[]
  backends: AgentBackendStatus[]
  ttsEngine: TtsEngineId
  resourceId: DoubaoTtsResourceId
}): HiringCandidateProfile {
  const seed = CANDIDATE_POOL[(args.ordinal - 1) % CANDIDATE_POOL.length] ?? CANDIDATE_POOL[0]
  const readyBackend = args.backends.find((b) => b.ui_status.primary === 'ready') ?? args.backends[0]
  const preferCalmer = (args.negativeTags ?? []).includes('prefer_calmer_persona')
  return {
    candidate_id: args.candidateId,
    ordinal: args.ordinal,
    display_name: args.ordinal > CANDIDATE_POOL.length ? `${seed.display_name} #${args.ordinal}` : seed.display_name,
    color_token: seed.color_token,
    work_soul_summary: `${seed.work_soul_summary} Tailored for: ${args.roleIntent.slice(0, 72)}`,
    work_soul_markdown: `${seed.work_soul_markdown}\n\n## Role Brief\n${args.roleIntent}`,
    persona: {
      enabled: true,
      calm_mode: preferCalmer,
      style_markdown: preferCalmer ? 'Concise, analytical, and strictly matter-of-fact.' : seed.style_markdown,
      voice_profile: {
        tts_engine: args.ttsEngine,
        doubao_resource_id: args.resourceId,
        speaker_id: speakerIdForResource(args.resourceId, args.ordinal),
        speech_rate: 8,
        loudness_rate: 0,
        emotion_scale_tenths: preferCalmer ? 10 : 12,
        tone_hint: preferCalmer ? null : 'calm and collaborative',
      },
      persona_rev: 1,
    },
    recommended_backend_id: readyBackend?.backend_id ?? null,
    recommended_model_id: readyBackend?.available_models[0] ?? null,
    recommended_skills: [...seed.recommended_skills],
    recommended_mcp_servers: [...seed.recommended_mcp_servers],
  }
}

export function buildDemoPeerVerdict(
  reviewerBotId: string,
  reviewerName: string,
  index: number,
  nowMs: number,
): HiringPeerReviewEntry {
  return {
    reviewer_bot_id: reviewerBotId,
    reviewer_name: reviewerName,
    verdict: index === 0 ? 'recommend_hire' : index === 1 ? 'observe_with_caution' : 'recommend_reject',
    summary:
      index === 0
        ? 'Strong architectural clarity and crisp boundary discipline.'
        : 'Solid baseline; probe error-recovery and rollback details further.',
    risk_points:
      index === 0
        ? ['Verify long-session memory hygiene under high concurrency.']
        : ['Ask for concrete rollback steps on partial failure.'],
    follow_up_questions: [
      index === 0
        ? 'How would you verify zero resource leaks when an active voice session closes unexpectedly?'
        : 'Walk through how you guard against stale async responses after a rapid workspace switch.',
    ],
    created_at_ms: nowMs,
  }
}
