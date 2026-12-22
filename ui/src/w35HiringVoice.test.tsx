// Wave 3.5 Comprehensive Frontend Regression Suite (W35-UI-HIRING-VOICE).
// Covers: Tauri W35 IPC contracts, sidebar + passive chat entrypoints, all 8 boundary states,
// full Hiring FSM + PeerReview + OfferConfirmCard (<AvatarSetupDialog /> reuse & command_id idempotency),
// PersonaToggleControl (<=1024B UTF-8 & CAS rev), VoiceInterviewBar (<256B metadata & Space/button barge-in),
// SpeechOutputSection (engine catalog, resource/speaker mismatch, Keychain redacted enrollment),
// and <VoiceDictationControl /> (single-mic global mutex, caret insertion, reversible polish + Cmd+Z, unmount abort).
import { act, useRef, useState, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n, { SUPPORTED } from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TauriTransport, type TauriBridge } from './transport/tauriTransport'
import {
  abortActiveDictationControl,
  acquireDictationControl,
  getDictationMutexSnapshot,
  registerDictationControl,
  releaseDictationControl,
  resetDictationMutexForTests,
  setDictationControlPhase,
} from './stores/dictationMutex'
import { reduceHiringStreamEvent, reduceVoiceTtsStateEvent, INITIAL_HIRING_TTS_STATE } from './stores/hiringSliceTypes'
import { ComposerVoiceBar, ComposerVoiceMicTrigger } from './components/chat/ComposerVoiceBar'
import { TooltipProvider } from './components/ui/tooltip'
import { AppShell } from './components/shell/AppShell'
import { HiringDrawer } from './components/hiring/HiringDrawer'
import { HiringSuggestionCard } from './components/hiring/HiringSuggestionCard'
import { PersonaToggleControl } from './components/hiring/PersonaToggleControl'
import { VoiceInterviewBar } from './components/hiring/VoiceInterviewBar'
import { SpeechOutputSection } from './components/settings/SpeechOutputSection'
import { VoiceDictationControl } from './components/voice/VoiceDictationControl'
import { buildDemoHiringCandidate } from './transport/demoW35Seed'
import {
  DEFAULT_DOUBAO_ASR_RESOURCE_ID,
  DEFAULT_DOUBAO_SPEAKER_ID,
  DEFAULT_DOUBAO_TTS_RESOURCE_ID,
  detectPassiveHiringSuggestion,
  DOUBAO_TTS_RESOURCE_CATALOG,
  isSpeakerCompatibleWithResource,
  makeStableOfferCommandId,
} from './lib/hiringHelpers'
import { bindingFor, formatBinding, matches } from './keymap'
import type { PersonaOverlay } from '@hexagon/protocol-ts'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function waitMs(ms = 75) {
  await act(async () => {
    await new Promise((r) => setTimeout(r, ms))
  })
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  resetDictationMutexForTests()
  demo = new DemoTransport()
  demo.w35.stepDelayMs = 10
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  resetDictationMutexForTests()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('W35 Transport: TauriDesktopBridge exact IPC & <256B TTS event contracts', () => {
  it('invokes hex_voice_start_interview_capture, hex_voice_barge_in_interrupt, hex_speech_enroll_credential, and filters hex://voice-tts-state', async () => {
    const calls: { cmd: string; args: Record<string, unknown> | undefined }[] = []
    const listeners = new Map<string, ((ev: { payload: unknown }) => void)[]>()
    let unlistenCount = 0

    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args })
        if (cmd === 'hex_voice_start_interview_capture') {
          return { started: true, sample_rate_hz: 16000, max_duration_ms: 300000 } as T
        }
        if (cmd === 'hex_voice_barge_in_interrupt') {
          return { interrupted: true, session_id: 'hire-1', utterance_seq: 4 } as T
        }
        if (cmd === 'hex_speech_enroll_credential') {
          return {
            credential_receipt_id: 'rcpt-1',
            provider: 'doubao_speech',
            fingerprint_redacted: 'ref-aabbccddeeff',
          } as T
        }
        return {} as T
      },
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        const list = listeners.get(event) ?? []
        list.push(handler as (ev: { payload: unknown }) => void)
        listeners.set(event, list)
        return () => {
          unlistenCount += 1
        }
      },
    }

    const transport = new TauriTransport(bridge)
    const cap = await transport.startInterviewVoiceCapture()
    expect(cap.started).toBe(true)
    expect(calls[0]).toEqual({ cmd: 'hex_voice_start_interview_capture', args: {} })

    const ack = await transport.bargeInInterruptVoice({ sessionId: 'hire-1', utteranceSeq: 4 })
    expect(ack).toEqual({ interrupted: true, session_id: 'hire-1', utterance_seq: 4 })
    expect(calls[1]).toEqual({
      cmd: 'hex_voice_barge_in_interrupt',
      args: { sessionId: 'hire-1', utteranceSeq: 4 },
    })

    const enroll = await transport.enrollSpeechCredential({
      provider: 'doubao_speech',
      challengeId: 'ch-1',
    })
    expect(enroll.fingerprint_redacted).toBe('ref-aabbccddeeff')
    expect(calls[2]).toEqual({
      cmd: 'hex_speech_enroll_credential',
      args: { provider: 'doubao_speech', challengeId: 'ch-1' },
    })

    const received: unknown[] = []
    const unsub = await transport.subscribeVoiceTtsState((ev) => received.push(ev))
    const emit = (payload: unknown) => {
      for (const fn of listeners.get('hex://voice-tts-state') ?? []) fn({ payload })
    }
    emit({
      session_id: 'hire-1',
      utterance_seq: 5,
      state: 'playing',
      speaking: true,
      buffered_ms: 180,
    })
    // Oversized or PCM-carrying payload must be dropped fail-closed
    emit({
      session_id: 'hire-1',
      utterance_seq: 6,
      state: 'playing',
      speaking: true,
      buffered_ms: 180,
      pcm_base64: 'AAAA',
    })
    expect(received).toHaveLength(1)
    unsub()
    expect(unlistenCount).toBe(1)
    await transport.dispose()
  })
})

describe('W35 Entrypoints: Sidebar nav + draft dot & Passive Chat suggestion card', () => {
  it('renders Hiring nav below Bots & Groups with 6px static draft dot when unfinished draft exists', async () => {
    await act(async () => {
      await useAppStore.getState().startHiringSession({
        roleIntent: 'Rust security reviewer',
        workspaceScopeId: null,
        targetGroupId: null,
      })
    })
    await renderNode(
      <AppShell>
        <div>Body</div>
      </AppShell>,
    )
    const navButtons = Array.from(container!.querySelectorAll<HTMLElement>('[data-nav-view]')).map((el) =>
      el.getAttribute('data-nav-view'),
    )
    expect(navButtons.indexOf('hiring')).toBe(navButtons.indexOf('bots') + 1)
    expect(container!.querySelector('[data-hiring-nav-dot]')).not.toBeNull()
  })

  it('detects passive role-gap suggestion and starts interview or dismisses cleanly', async () => {
    const detected = detectPassiveHiringSuggestion([
      {
        seq: 1,
        session_id: 's1',
        timestamp_ms: Date.now(),
        kind: {
          kind: 'user_message',
          text: 'We need a dedicated Rust audio security reviewer on this team.',
          attachments: [],
          mentions: [],
        },
      },
    ])
    expect(detected).not.toBeNull()
    const onStart = vi.fn()
    const onDismiss = vi.fn()
    await renderNode(
      <HiringSuggestionCard suggestion={detected!} onStartInterview={onStart} onDismiss={onDismiss} />,
    )
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-suggestion-start]')?.click()
    })
    expect(onStart).toHaveBeenCalledTimes(1)
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-suggestion-dismiss]')?.click()
    })
    expect(onDismiss).toHaveBeenCalledTimes(1)
  })
})

describe('W35 Boundary States & Full Hiring FSM', () => {
  it('Boundary #1 (no ready engine) & Boundary #2 (0 local projects): shows guidance banner, aria-disabled CTA, and silent zero-projects pill', async () => {
    await act(async () => {
      useAppStore.setState({
        backends: useAppStore.getState().backends.map((b) => ({
          ...b,
          ui_status: { ...b.ui_status, primary: 'unauthenticated' as const },
        })),
        boundWorkspaces: [],
        projects: [],
      })
    })
    await renderNode(<HiringDrawer />)

    expect(container!.querySelector('[data-slot="hiring-no-engine-banner"]')).not.toBeNull()
    expect(container!.querySelector('[data-slot="hiring-zero-projects-pill"]')).not.toBeNull()
    const startBtn = container!.querySelector<HTMLButtonElement>('[data-hiring-start-btn]')
    expect(startBtn?.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-goto-engines-btn]')?.click()
    })
    expect(useAppStore.getState().activeView).toBe('usage')
  })

  it('Boundary #3 & #7 & Full FSM: 0ms jump without project, streaming turn, swap 5/8 caps, PeerReview + follow-up + Esc isolation, and OfferConfirmCard reusing AvatarSetupDialog + command_id idempotency', async () => {
    const existingGroup = useAppStore.getState().groups[0]
    expect(existingGroup).toBeDefined()

    // Start without project (0ms direct jump to interviewing) and standalone (0 veterans)
    await act(async () => {
      const s = await useAppStore.getState().startHiringSession({
        roleIntent: 'Rust async reviewer',
        workspaceScopeId: null,
        targetGroupId: null,
      })
      expect(s?.state).toBe('interviewing')
      expect(s?.prestudy_status.kind).toBe('skipped_no_workspace')
    })

    await renderNode(<HiringDrawer />)
    // Boundary #7: peer review button disabled when standalone / 0 veterans
    const peerBtnDisabled = container!.querySelector<HTMLButtonElement>('[data-hiring-peer-review-btn]')
    expect(peerBtnDisabled?.getAttribute('aria-disabled')).toBe('true')

    // Send interview turn & verify streaming finishes
    const input = container!.querySelector<HTMLTextAreaElement>('[data-hiring-interview-input]')!
    await act(async () => {
      setInputValue(input, 'How do you prevent stale async races?')
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-send-turn-btn]')?.click()
    })
    await waitMs(80)
    expect(container!.querySelectorAll('[data-interview-msg="candidate"]').length).toBeGreaterThanOrEqual(2)

    // Swap 5 times to trigger soft warning, then up to 8 for hard cap
    for (let i = 0; i < 5; i += 1) {
      await act(async () => {
        await useAppStore.getState().swapHiringCandidate({
          negativeTags: ['too_verbose'],
          note: `swap ${i + 1}`,
        })
      })
    }
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-swap-btn]')?.click()
    })
    expect(container!.querySelector('[data-swap-soft-warning]')).not.toBeNull()

    for (let i = 5; i < 8; i += 1) {
      await act(async () => {
        await useAppStore.getState().swapHiringCandidate({ negativeTags: ['prefer_calmer_persona'] })
      })
    }
    expect(container!.querySelector('[data-swap-hard-cap]')).not.toBeNull()

    // Bind a group with veteran bots to verify PeerReview + follow-up fill + Escape isolation
    await act(async () => {
      const cur = useAppStore.getState().hiringSession!
      useAppStore.setState({
        hiringSession: { ...cur, target_group_id: existingGroup.group_id },
      })
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-peer-review-btn]')?.click()
    })
    expect(container!.querySelector('[data-slot="hiring-peer-review-panel"]')).not.toBeNull()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-peer-review-submit]')?.click()
    })
    await waitMs(90)
    const followUpBtn = container!.querySelector<HTMLButtonElement>('[data-peer-followup-btn]')
    expect(followUpBtn).not.toBeNull()

    // Escape closes ONLY PeerReviewPanel, keeping HiringDrawer intact
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(container!.querySelector('[data-slot="hiring-peer-review-panel"]')).toBeNull()
    expect(container!.querySelector('[data-slot="hiring-drawer"]')).not.toBeNull()

    // Open OfferConfirmCard and verify global <AvatarSetupDialog /> reuse
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-offer-btn]')?.click()
    })
    expect(document.querySelector('[data-slot="hiring-offer-dialog"]')).not.toBeNull()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-offer-edit-avatar-btn]')?.click()
    })
    expect(document.querySelector('[data-slot="avatar-setup-dialog"]')).not.toBeNull()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-avatar-cancel-btn]')?.click()
    })

    // Confirm Offer + verify command_id idempotency on duplicate call
    const sessionBeforeOffer = useAppStore.getState().hiringSession!
    const stableCmdId = makeStableOfferCommandId(
      sessionBeforeOffer.hiring_id,
      sessionBeforeOffer.current_candidate?.candidate_id,
    )
    const r1 = await demo.command({
      op: 'extend_hiring_offer',
      command_id: stableCmdId,
      hiring_id: sessionBeforeOffer.hiring_id,
      display_name: 'Hired Bot',
      import_interview_summary: true,
    })
    const r2 = await demo.command({
      op: 'extend_hiring_offer',
      command_id: stableCmdId,
      hiring_id: sessionBeforeOffer.hiring_id,
      display_name: 'Hired Bot',
      import_interview_summary: true,
    })
    expect(r1.op === 'hiring_offer_accepted' && r2.op === 'hiring_offer_accepted' && r1.bot.bot_id === r2.bot.bot_id).toBe(true)
  })

  it('Boundary #6 (PreStudy unauthorized + truncated + skip) & Boundary #8 (34px resume banner + AlertDialog Cancel focus + 0 residue discard)', async () => {
    demo.w35.prestudyModeOverride = 'unauthorized'
    const wsId = useAppStore.getState().boundWorkspaces[0]?.scope_id ?? 'ws-demo-1'
    await act(async () => {
      await useAppStore.getState().startHiringSession({
        roleIntent: 'Kernel engineer',
        workspaceScopeId: wsId,
      })
    })
    await waitMs(70)
    // Simulate returning to HiringDrawer with an unfinished draft (banner visible)
    await act(async () => {
      useAppStore.setState({ hiringDraftBannerDismissed: false })
    })
    await renderNode(<HiringDrawer />)

    expect(container!.querySelector('[data-slot="hiring-resume-banner"]')).not.toBeNull()
    // Continue into unauthorized prestudy card
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-resume-continue]')?.click()
    })
    expect(container!.querySelector('[data-prestudy-kind="unauthorized"]')).not.toBeNull()

    // Skip prestudy jumps directly to interviewing
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-prestudy-skip-btn]')?.click()
    })
    expect(useAppStore.getState().hiringSession?.state).toBe('interviewing')

    // Click exit -> AlertDialog opens with Cancel focused first, confirm deletes with 0 residue
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-exit-btn]')?.click()
    })
    await waitMs(20)
    const cancelBtn = document.querySelector<HTMLButtonElement>('[data-hiring-discard-cancel]')
    expect(cancelBtn).not.toBeNull()
    expect(document.activeElement).toBe(cancelBtn)

    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-hiring-discard-confirm]')?.click()
    })
    expect(useAppStore.getState().hiringSession).toBeNull()
    const checkAfter = await demo.query({ op: 'get_active_hiring_session' })
    expect(checkAfter.op === 'active_hiring_session' && checkAfter.session).toBeNull()
  })
})

describe('W35 PersonaToggleControl, VoiceInterviewBar, SpeechOutputSection & Site-Wide VoiceDictationControl', () => {
  it('PersonaToggleControl validates <=1024B UTF-8, calm_mode override, and CAS expected_persona_rev', async () => {
    function Harness() {
      const [val, setVal] = useState<PersonaOverlay>({
        enabled: true,
        calm_mode: false,
        style_markdown: 'Concise and warm',
        voice_profile: { tts_engine: 'doubao_tts3', emotion_scale_tenths: 14, tone_hint: 'friendly' },
        persona_rev: 0,
      })
      return (
        <div>
          <PersonaToggleControl idPrefix="test" value={val} onChange={setVal} />
          <output data-emotion>{val.voice_profile?.emotion_scale_tenths ?? ''}</output>
          <output data-tone>{val.voice_profile?.tone_hint ?? ''}</output>
        </div>
      )
    }

    await renderNode(<Harness />)
    expect(container!.querySelector('[data-slot="persona-honest-notice"]')).not.toBeNull()

    // Enable calm mode -> forces emotion_scale_tenths = 10 & clears tone_hint
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-persona-calm-switch="test"]')?.click()
    })
    expect(container!.querySelector('[data-emotion]')?.textContent).toBe('10')
    expect(container!.querySelector('[data-tone]')?.textContent).toBe('')

    // Exceed 1,024 UTF-8 bytes -> shows validation error
    const ta = container!.querySelector<HTMLTextAreaElement>('[data-persona-style-textarea="test"]')!
    await act(async () => {
      setInputValue(ta, '字'.repeat(400)) // 1200 bytes UTF-8
    })
    expect(container!.querySelector('[data-persona-validation-error="test"]')).not.toBeNull()

    // CAS expected_persona_rev update & stale rev rejection
    const bot = useAppStore.getState().bots[0]
    const updated = await useAppStore.getState().updateBotPersona({
      botId: bot.bot_id,
      expectedPersonaRev: 0,
      persona: { enabled: true, calm_mode: true, style_markdown: 'Analytical' },
    })
    expect(updated?.persona?.persona_rev).toBe(1)

    await expect(
      demo.command({
        op: 'update_bot_persona',
        bot_id: bot.bot_id,
        expected_persona_rev: 0,
        persona: { enabled: true, calm_mode: false, style_markdown: 'Stale' },
      }),
    ).rejects.toThrow(/revision conflict/i)
  })

  it('VoiceInterviewBar handles <256B TTS metadata, unfocused non-IME Space/button Barge-in, and runtime error typing fallback', async () => {
    await act(async () => {
      await useAppStore.getState().startHiringSession({ roleIntent: 'Audio engineer', workspaceScopeId: null })
    })
    const hiringId = useAppStore.getState().hiringSession!.hiring_id
    const focusSpy = vi.fn()

    await renderNode(
      <div>
        <textarea data-test-input />
        <VoiceInterviewBar speakReply={true} onToggleSpeakReply={() => {}} onFocusComposer={focusSpy} />
      </div>,
    )

    // Emit <256B playing metadata
    await act(async () => {
      demo.w35.emitTtsState({
        session_id: hiringId,
        utterance_seq: 2,
        state: 'playing',
        speaking: true,
        buffered_ms: 220,
      })
    })
    expect(container!.querySelector('[data-slot="voice-tts-playing-strip"]')).not.toBeNull()

    // Space inside focused textarea MUST NOT trigger barge-in
    const ta = container!.querySelector<HTMLTextAreaElement>('[data-test-input]')!
    ta.focus()
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true }))
    })
    expect(useAppStore.getState().hiringTtsState.speaking).toBe(true)

    // Space when unfocused & non-IME triggers barge-in
    ta.blur()
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true }))
    })
    expect(useAppStore.getState().hiringTtsState.phase).toBe('interrupted')
    expect(focusSpy).toHaveBeenCalled()

    // Runtime error banner preserves typing fallback
    await act(async () => {
      demo.w35.emitTtsState({
        session_id: hiringId,
        utterance_seq: 3,
        state: 'error',
        speaking: false,
        buffered_ms: 0,
        diagnostic_code: 'resource_speaker_mismatch',
      })
    })
    expect(container!.querySelector('[data-slot="voice-tts-error-banner"]')).not.toBeNull()
  })

  it('SpeechOutputSection renders engine catalog, OpenAI migration warning, Keychain redacted enrollment (0 plaintext), and paired resource/speaker mismatch recovery', async () => {
    await renderNode(<SpeechOutputSection />)

    // Default speechConfig & catalog order aligned to Seed-TTS 3.0 default & official 4-tier rules
    expect(DEFAULT_DOUBAO_TTS_RESOURCE_ID).toBe('seed_tts30')
    expect(DEFAULT_DOUBAO_SPEAKER_ID).toBe('multi_female_vv_v3_uranus_bigtts')
    expect(DEFAULT_DOUBAO_ASR_RESOURCE_ID).toBe('volc.seedasr.sauc.duration')
    expect(useAppStore.getState().speechConfig?.doubao_config?.tts_resource_id).toBe('seed_tts30')
    expect(useAppStore.getState().speechConfig?.doubao_config?.default_speaker_id).toBe(
      'multi_female_vv_v3_uranus_bigtts',
    )
    expect(useAppStore.getState().speechConfig?.doubao_config?.asr_resource_id).toBe('volc.seedasr.sauc.duration')
    expect(DOUBAO_TTS_RESOURCE_CATALOG.map((item) => item.resourceId)).toEqual([
      'seed_tts30',
      'seed_tts20',
      'seed_icl20',
      'seed_tts10',
    ])
    expect(DOUBAO_TTS_RESOURCE_CATALOG.find((r) => r.resourceId === 'seed_tts30')?.wireLabel).toBe(
      'doubao-seed-tts-3.0',
    )
    const expectedSuffixByResource: Record<string, RegExp> = {
      seed_tts30: /[（(]3\.0[）)]$/,
      seed_tts20: /[（(]2\.0[）)]$/,
      seed_icl20: /[（(]ICL 2\.0[）)]$/,
      seed_tts10: /[（(]1\.0[）)]$/,
    }
    for (const item of DOUBAO_TTS_RESOURCE_CATALOG) {
      expect(item.speakers.length).toBeGreaterThan(0)
      for (const sp of item.speakers) {
        expect(sp.speakerId.startsWith('BV')).toBe(false)
        expect(isSpeakerCompatibleWithResource(item.resourceId, sp.speakerId)).toBe(true)
        for (const loc of SUPPORTED) {
          const label = i18n.getFixedT(loc)(sp.labelKey)
          expect(label).toMatch(expectedSuffixByResource[item.resourceId])
        }
      }
      // Demo candidates always receive a generation-compatible speaker
      const demoCand = buildDemoHiringCandidate({
        candidateId: `cand-${item.resourceId}`,
        ordinal: 1,
        roleIntent: 'Audio engineer',
        backends: useAppStore.getState().backends,
        ttsEngine: 'doubao_tts3',
        resourceId: item.resourceId,
      })
      expect(
        isSpeakerCompatibleWithResource(item.resourceId, demoCand.persona?.voice_profile?.speaker_id ?? ''),
      ).toBe(true)
    }

    // Complete 4-generation positive & negative compatibility matrix
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'multi_female_vv_v3_uranus_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'multi_female_tuanzi_v3_uranus_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'S_custom_voice_icl20_demo')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'zh_female_vv_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'zh_female_shuangkuaisisi_moon_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'BV700_V2_streaming')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'icl_demo_20')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'zh_female_vv_jupiter_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts30', 'saturn_zh_female_aojiaonvyou_tob')).toBe(false)

    expect(isSpeakerCompatibleWithResource('seed_tts20', 'zh_female_vv_uranus_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts20', 'multi_female_vv_v3_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts20', 'zh_female_shuangkuaisisi_moon_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts20', 'S_custom_voice_icl20_demo')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts20', 'icl_demo_20')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts20', 'BV700_V2_streaming')).toBe(false)

    expect(isSpeakerCompatibleWithResource('seed_icl20', 'S_custom_voice_icl20_demo')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_icl20', 'icl_demo_20')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_icl20', 'multi_female_vv_v3_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_icl20', 'zh_female_vv_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_icl20', 'zh_female_shuangkuaisisi_moon_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_icl20', 'BV700_V2_streaming')).toBe(false)

    expect(isSpeakerCompatibleWithResource('seed_tts10', 'zh_female_shuangkuaisisi_moon_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'zh_male_x_mars_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'zh_female_x_wvae_bigtts')).toBe(true)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'BV700_V2_streaming')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'zh_female_vv_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'multi_female_vv_v3_uranus_bigtts')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'S_custom_voice_icl20_demo')).toBe(false)
    expect(isSpeakerCompatibleWithResource('seed_tts10', 'icl_demo_20')).toBe(false)

    // Keychain enrollment shows redacted ref-* fingerprint only
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-speech-enroll-btn="doubao_speech"]')?.click()
    })
    const storedEl = container!.querySelector('[data-speech-key-stored="doubao_speech"]')
    expect(storedEl?.textContent).toMatch(/ref-[a-f0-9]{12}/)

    // (seed_tts30, multi_female_vv_v3_uranus_bigtts) passes TestSpeechRoute (ok: true) once enrolled
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-speech-test-route-btn]')?.click()
    })
    expect(useAppStore.getState().speechRouteTestResult?.ok).toBe(true)
    expect(
      container!.querySelector('[data-slot="speech-route-test-result"]')?.getAttribute('data-diagnostic-code'),
    ).toBe('ok')

    // (seed_tts30, zh_female_vv_uranus_bigtts) triggers resource_speaker_mismatch
    const speakerInput = container!.querySelector<HTMLInputElement>('[data-speech-speaker-input]')!
    const pairingHint = container!.querySelector('[data-speech-speaker-pairing-hint]')?.textContent ?? ''
    expect(pairingHint).toContain('doubao-seed-tts-3.0')
    expect(pairingHint).toContain('seed-tts-2.0')
    expect(pairingHint).toContain('seed-icl-2.0')
    expect(pairingHint).toContain('seed-tts-1.0')
    await act(async () => {
      setInputValue(speakerInput, 'zh_female_vv_uranus_bigtts')
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-speech-test-route-btn]')?.click()
    })
    const resultEl = container!.querySelector('[data-slot="speech-route-test-result"]')
    expect(resultEl?.getAttribute('data-diagnostic-code')).toBe('resource_speaker_mismatch')

    // (seed_icl20, zh_female_vv_uranus_bigtts) also triggers resource_speaker_mismatch
    await act(async () => {
      const res = await useAppStore.getState().testSpeechRoute({
        kind: 'tts',
        ttsResourceId: 'seed_icl20',
        speakerId: 'zh_female_vv_uranus_bigtts',
      })
      expect(res?.ok).toBe(false)
      expect(res?.diagnostic_code).toBe('resource_speaker_mismatch')
    })

    // Preserves explicit asr_resource_id and defaults to volc.seedasr.sauc.duration when absent
    await act(async () => {
      useAppStore.setState({
        speechConfig: {
          ...useAppStore.getState().speechConfig!,
          doubao_config: {
            ...useAppStore.getState().speechConfig?.doubao_config,
            asr_resource_id: 'volc.custom.asr.explicit',
            tts_resource_id: 'seed_tts30',
            default_speaker_id: 'multi_female_vv_v3_uranus_bigtts',
          },
        },
      })
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-speech-sse-switch]')?.click()
    })
    expect(useAppStore.getState().speechConfig?.doubao_config?.asr_resource_id).toBe('volc.custom.asr.explicit')

    await act(async () => {
      useAppStore.setState({
        speechConfig: {
          ...useAppStore.getState().speechConfig!,
          doubao_config: {
            asr_resource_id: null,
            tts_resource_id: 'seed_tts30',
            default_speaker_id: 'multi_female_vv_v3_uranus_bigtts',
          },
        },
      })
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-speech-sse-switch]')?.click()
    })
    expect(useAppStore.getState().speechConfig?.doubao_config?.asr_resource_id).toBe('volc.seedasr.sauc.duration')

    // Select open_ai_tts -> displays migration warning
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-tts-engine-select="open_ai_tts"]')?.click()
    })
    expect(container!.querySelector('[data-tts-migration-warning="open_ai_tts"]')).not.toBeNull()
  })

  it('VoiceDictationControl enforces global single-mic mutex (lossless commit A -> start B), caret insertion, reversible polish + Cmd+Z, Opt+Shift+V keymap, and unmount auto-abort', async () => {
    expect(bindingFor('toggleVoiceDictation')).toBe('alt+shift+V')
    expect(formatBinding('alt+shift+V', true)).toBe('⌥⇧V')
    expect(
      matches(new KeyboardEvent('keydown', { key: '◊', code: 'KeyV', altKey: true, shiftKey: true }), 'alt+shift+V', true),
    ).toBe(true)

    await act(async () => {
      await useAppStore.getState().requestSystemPermission('microphone')
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
        ai_polish_enabled: true,
      })
    })
    demo.w34b.demoTranscriptOverride = {
      raw_text: 'raw text',
      polished_text: 'Polished text.',
      used_polish: true,
    }

    function DualHarness({ showB = true }: { showB?: boolean }) {
      const [valA, setValA] = useState('Hello  world')
      const [valB, setValB] = useState('')
      const refA = useRef<HTMLTextAreaElement | null>(null)
      const refB = useRef<HTMLTextAreaElement | null>(null)
      return (
        <div>
          <div className="relative">
            <textarea ref={refA} data-box-a value={valA} onChange={(e) => setValA(e.target.value)} />
            <VoiceDictationControl id="box-a" variant="compact-inline" value={valA} onChange={setValA} inputRef={refA} />
          </div>
          {showB && (
            <div className="relative">
              <textarea ref={refB} data-box-b value={valB} onChange={(e) => setValB(e.target.value)} />
              <VoiceDictationControl id="box-b" variant="compact-inline" value={valB} onChange={setValB} inputRef={refB} />
            </div>
          )}
        </div>
      )
    }

    await renderNode(<DualHarness showB={true} />)
    const taA = container!.querySelector<HTMLTextAreaElement>('[data-box-a]')!
    taA.focus()
    taA.setSelectionRange(6, 6)

    // Start mic A
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-trigger="box-a"]')?.click()
    })
    expect(getDictationMutexSnapshot().activeControlId).toBe('box-a')

    // Click mic B while A is recording -> A commits losslessly at caret 6, calm toast emitted, B starts
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-trigger="box-b"]')?.click()
    })
    expect(taA.value).toBe('Hello Polished text. world')
    expect(getDictationMutexSnapshot().activeControlId).toBe('box-b')

    // Reversible polish toggle on box A switches back to raw text
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-polish-toggle="box-a"]')?.click()
    })
    expect(taA.value).toBe('Hello raw text world')

    // Unmounting box B while active auto-aborts and releases mutex to idle
    await renderNode(<DualHarness showB={false} />)
    expect(getDictationMutexSnapshot().activeControlId).toBeNull()
    expect(getDictationMutexSnapshot().phase).toBe('idle')
  })

  it('P1: split slot="bar" + slot="trigger" (variant="inline-bar") share waveform/timer, non-zero caret commit, and polish toggle', async () => {
    await act(async () => {
      await useAppStore.getState().requestSystemPermission('microphone')
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
        ai_polish_enabled: true,
      })
    })
    let emittedLevel: ((ev: { rms: number; elapsed_ms: number }) => void) | null = null
    const origSubLevel = demo.subscribeVoiceLevel.bind(demo)
    vi.spyOn(demo, 'subscribeVoiceLevel').mockImplementation(async (handler) => {
      emittedLevel = handler
      return origSubLevel(handler)
    })
    demo.w34b.demoTranscriptOverride = {
      raw_text: 'raw split',
      polished_text: 'Polished split.',
      used_polish: true,
    }

    function SplitHarness() {
      const [val, setVal] = useState('Hello  world')
      const ref = useRef<HTMLTextAreaElement | null>(null)
      return (
        <div>
          <textarea ref={ref} data-split-ta value={val} onChange={(e) => setVal(e.target.value)} />
          <VoiceDictationControl id="split-demo" variant="inline-bar" slot="bar" value={val} onChange={setVal} inputRef={ref} />
          <VoiceDictationControl id="split-demo" variant="inline-bar" slot="trigger" value={val} onChange={setVal} inputRef={ref} />
        </div>
      )
    }

    await renderNode(<SplitHarness />)
    const ta = container!.querySelector<HTMLTextAreaElement>('[data-split-ta]')!
    ta.focus()
    ta.setSelectionRange(6, 6)

    // Click trigger -> starts recording
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-trigger="split-demo"]')?.click()
    })
    expect(container!.querySelector('[data-slot="dictation-recording-bar"]')).not.toBeNull()

    // Emit voice level -> bar's timer updates to 00:04
    await act(async () => {
      emittedLevel?.({ rms: 120, elapsed_ms: 4000 })
    })
    expect(container!.querySelector('[data-slot="dictation-recording-bar"]')?.textContent).toContain('00:04')

    // Click Finish on bar -> commits at non-zero caret 6 captured by trigger, renders polish pill on bar
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-finish="split-demo"]')?.click()
    })
    expect(ta.value).toBe('Hello Polished split. world')
    expect(container!.querySelector('[data-slot="dictation-polish-pill"]')).not.toBeNull()

    // Toggle polish on bar -> reverts to raw text
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-polish-toggle="split-demo"]')?.click()
    })
    expect(ta.value).toBe('Hello raw split world')
  })

  it('P5: VoiceInterviewBar Boundary #4 opens unconfigured popover even with STT & local fallback enabled, and local fallback CTA enables speakReply', async () => {
    await act(async () => {
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
      })
      useAppStore.setState({
        speechConfig: {
          stt_provider_key_states: [{ provider: 'doubao_speech', key_state: { kind: 'missing' } }],
          tts_engine: 'doubao_tts3',
          doubao_config: {
            asr_resource_id: 'volc.seedasr.sauc.duration',
            tts_resource_id: 'seed_tts30',
            default_speaker_id: 'multi_female_vv_v3_uranus_bigtts',
          },
          allow_local_tts_fallback: true,
        },
      })
    })
    const onToggle = vi.fn()
    await renderNode(
      <VoiceInterviewBar speakReply={false} onToggleSpeakReply={onToggle} onFocusComposer={() => {}} />,
    )

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-voice-reply-toggle]')?.click()
    })
    expect(onToggle).not.toHaveBeenCalled()
    expect(document.querySelector('[data-slot="hiring-voice-unconfigured-popover"]')).not.toBeNull()

    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-hiring-voice-use-local-fallback]')?.click()
    })
    expect(onToggle).toHaveBeenCalledWith(true)
    expect(document.querySelector('[data-slot="hiring-voice-unconfigured-popover"]')).toBeNull()
  })

  it('P4: PersonaToggleControl emotion_scale_tenths slider adjusts 10..=15 (1.0-1.5), initializes null voice_profile to seed_tts30 + multi_female_vv_v3_uranus_bigtts, and locks disabled at 10 in calm_mode', async () => {
    await act(async () => {
      useAppStore.setState({ speechConfig: null })
    })
    function EmotionHarness() {
      const [val, setVal] = useState<PersonaOverlay>({
        enabled: true,
        calm_mode: false,
        style_markdown: 'Clear and direct',
        voice_profile: null,
        persona_rev: 0,
      })
      return (
        <div>
          <PersonaToggleControl idPrefix="emo" value={val} onChange={setVal} />
          <output data-emo-tenths>{val.voice_profile?.emotion_scale_tenths ?? ''}</output>
          <output data-emo-resource>{val.voice_profile?.doubao_resource_id ?? ''}</output>
          <output data-emo-speaker>{val.voice_profile?.speaker_id ?? ''}</output>
        </div>
      )
    }

    await renderNode(<EmotionHarness />)
    const slider = container!.querySelector<HTMLInputElement>('[data-persona-emotion-slider="emo"]')!
    expect(slider).not.toBeNull()
    expect(slider.disabled).toBe(false)

    await act(async () => {
      setInputValue(slider, '14')
      slider.dispatchEvent(new Event('change', { bubbles: true }))
    })
    expect(container!.querySelector('[data-emo-tenths]')?.textContent).toBe('14')
    expect(container!.querySelector('[data-emo-resource]')?.textContent).toBe('seed_tts30')
    expect(container!.querySelector('[data-emo-speaker]')?.textContent).toBe('multi_female_vv_v3_uranus_bigtts')
    expect(container!.querySelector('[data-persona-emotion-value="emo"]')?.textContent).toBe('1.4')

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-persona-calm-switch="emo"]')?.click()
    })
    expect(slider.disabled).toBe(true)
    expect(container!.querySelector('[data-emo-tenths]')?.textContent).toBe('10')
    expect(container!.querySelector('[data-persona-emotion-value="emo"]')?.textContent).toBe('1.0')
    expect(container!.querySelector('[data-persona-emotion-locked="emo"]')).not.toBeNull()
  })

  it('P2: enrollSpeechCredential fails closed on non-desktop clients with unsupported_platform toast and 0 prepare_speech_credential RPCs', async () => {
    const commandSpy = vi.spyOn(demo, 'command')
    const nonDesktopClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      enrollSpeechCredential: undefined,
    })
    await act(async () => {
      useAppStore.setState({ client: nonDesktopClient, toasts: [] })
    })
    commandSpy.mockClear()

    let result: string | null = 'unexpected'
    await act(async () => {
      result = await useAppStore.getState().enrollSpeechCredential('doubao_speech')
    })

    expect(result).toBeNull()
    expect(
      commandSpy.mock.calls.filter(([req]) => req.op === 'prepare_speech_credential'),
    ).toHaveLength(0)
    const toasts = useAppStore.getState().toasts
    expect(toasts.some((toast) => toast.code === 'unsupported_platform')).toBe(true)

    // Restore original demo client before afterEach cleanup
    await act(async () => {
      useAppStore.setState({ client: demo })
    })
  })
})

describe('W35 R1 Review Fixes (B1–B4 + N1–N3)', () => {
  it('B1.1: A -> B async switch interrupted by C / abort / unmount never grants B, keeps A transcribing during handoff, and avoids dual mics', async () => {
    let resolveACommit!: () => void
    const aCommitPending = new Promise<void>((r) => { resolveACommit = r })
    let aToken = 0
    const observedPhases: string[] = []

    const unregA = registerDictationControl('ctrl-a', {
      commitAndRelease: async () => {
        setDictationControlPhase('ctrl-a', 'transcribing', aToken)
        observedPhases.push(`${getDictationMutexSnapshot().activeControlId}:${getDictationMutexSnapshot().phase}`)
        await aCommitPending
        releaseDictationControl('ctrl-a', aToken)
      },
      abortAndRelease: () => {
        releaseDictationControl('ctrl-a', aToken)
      },
    })
    const unregB = registerDictationControl('ctrl-b', {
      commitAndRelease: () => {},
      abortAndRelease: () => {},
    })
    const unregC = registerDictationControl('ctrl-c', {
      commitAndRelease: () => {},
      abortAndRelease: () => {},
    })

    const acqA = await acquireDictationControl('ctrl-a')
    expect(acqA.granted).toBe(true)
    aToken = acqA.token

    // Start A -> B handoff; while A is transcribing, C preempts B
    const bPromise = acquireDictationControl('ctrl-b')
    await Promise.resolve()
    expect(observedPhases).toContain('ctrl-a:transcribing')
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: 'ctrl-a', phase: 'transcribing' })

    const cPromise = acquireDictationControl('ctrl-c')
    resolveACommit()

    const [resB, resC] = await Promise.all([bPromise, cPromise])
    expect(resB.granted).toBe(false)
    expect(resC.granted).toBe(true)
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: 'ctrl-c', phase: 'recording' })

    // Now test abort during pending handoff: C -> B interrupted by abortActiveDictationControl()
    let resolveCCommit!: () => void
    const cPending = new Promise<void>((r) => { resolveCCommit = r })
    unregC()
    const unregC2 = registerDictationControl('ctrl-c2', {
      commitAndRelease: async () => { await cPending },
      abortAndRelease: () => {},
    })
    const acqC2 = await acquireDictationControl('ctrl-c2')
    expect(acqC2.granted).toBe(true)
    const b2Promise = acquireDictationControl('ctrl-b')
    await Promise.resolve()
    await abortActiveDictationControl()
    resolveCCommit()
    const resB2 = await b2Promise
    expect(resB2.granted).toBe(false)
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: null, phase: 'idle' })

    // Unmount before grant: B unregisters while awaiting A
    let resolveA2!: () => void
    const a2Pending = new Promise<void>((r) => { resolveA2 = r })
    unregA()
    const unregA2 = registerDictationControl('ctrl-a2', {
      commitAndRelease: async () => { await a2Pending },
      abortAndRelease: () => {},
    })
    await acquireDictationControl('ctrl-a2')
    const b3Promise = acquireDictationControl('ctrl-b')
    await Promise.resolve()
    unregB()
    resolveA2()
    const resB3 = await b3Promise
    expect(resB3.granted).toBe(false)
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: null, phase: 'idle' })

    unregC2()
    unregA2()
  })

  it('B1.2: changing aiPolishEnabled or languageHint mid-recording does NOT abort active VoiceDictationControl recording', async () => {
    await act(async () => {
      await useAppStore.getState().requestSystemPermission('microphone')
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
        ai_polish_enabled: true,
        language_hint: 'auto',
      })
    })
    const cancelSpy = vi.spyOn(demo, 'cancelVoiceCapture')

    function StableHarness() {
      const [val, setVal] = useState('')
      const ref = useRef<HTMLTextAreaElement | null>(null)
      return (
        <div className="relative">
          <textarea ref={ref} value={val} onChange={(e) => setVal(e.target.value)} />
          <VoiceDictationControl id="stable-rec" variant="compact-inline" value={val} onChange={setVal} inputRef={ref} />
        </div>
      )
    }

    await renderNode(<StableHarness />)
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-trigger="stable-rec"]')?.click()
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: 'stable-rec', phase: 'recording' })

    // Toggle settings mid-recording -> must NOT trigger cleanup or cancelVoiceCapture
    await act(async () => {
      await useAppStore.getState().updateVoiceSettings({
        ai_polish_enabled: false,
        language_hint: 'en',
      })
    })
    expect(cancelSpy).not.toHaveBeenCalled()
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: 'stable-rec', phase: 'recording' })
  })

  it('B1.3: ComposerVoiceBar cancel button AND Escape release dictationMutex to idle so next control emits NO switched-control toast', async () => {
    await act(async () => {
      await useAppStore.getState().requestSystemPermission('microphone')
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
      })
    })
    const sid = useAppStore.getState().activeSessionId!

    function ComposerAndOtherHarness() {
      const [other, setOther] = useState('')
      const composerRef = useRef<HTMLTextAreaElement | null>(null)
      const savedSelRef = useRef<{ start: number; end: number } | null>(null)
      const otherRef = useRef<HTMLTextAreaElement | null>(null)
      return (
        <div>
          <textarea ref={composerRef} data-composer-ta />
          <ComposerVoiceMicTrigger sessionId={sid} onOpenVoiceSettings={() => {}} onFocusComposer={() => {}} />
          <ComposerVoiceBar
            sessionId={sid}
            textareaRef={composerRef}
            savedSelRef={savedSelRef}
            onInsertApplied={() => {}}
          />
          <div className="relative">
            <textarea ref={otherRef} value={other} onChange={(e) => setOther(e.target.value)} />
            <VoiceDictationControl id="other-box" variant="compact-inline" value={other} onChange={setOther} inputRef={otherRef} />
          </div>
        </div>
      )
    }

    await renderNode(<ComposerAndOtherHarness />)

    // 1) Start composer recording, then cancel via [data-voice-cancel-btn]
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-voice-mic-btn]')?.click()
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: `chat-composer-${sid}`, phase: 'recording' })

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-voice-cancel-btn]')?.click()
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: null, phase: 'idle' })

    // 2) Start composer recording again, then cancel via Escape
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-voice-mic-btn]')?.click()
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: `chat-composer-${sid}`, phase: 'recording' })

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: null, phase: 'idle' })

    // 3) Starting another VoiceDictationControl emits NO switched-control toast
    await act(async () => {
      useAppStore.setState({ toasts: [] })
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dictation-trigger="other-box"]')?.click()
    })
    expect(getDictationMutexSnapshot()).toEqual({ activeControlId: 'other-box', phase: 'recording' })
    expect(useAppStore.getState().toasts).toHaveLength(0)
  })

  it('B2: monotonic utterance_seq & terminal guard drop stale/revival events across hex://voice-tts-state and HiringStreamEvent while allowing higher seq', async () => {
    // 1) Pure reducer tests for hex://voice-tts-state
    let st = reduceVoiceTtsStateEvent(INITIAL_HIRING_TTS_STATE, {
      session_id: 'h1',
      utterance_seq: 5,
      state: 'playing',
      speaking: true,
      buffered_ms: 100,
    })
    expect(st.phase).toBe('playing')
    expect(st.utteranceSeq).toBe(5)

    // Interrupted seq=5 -> terminalUtteranceSeq=5
    st = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 5,
      state: 'interrupted',
      speaking: false,
      buffered_ms: 0,
    })
    expect(st.phase).toBe('interrupted')
    expect(st.terminalUtteranceSeq).toBe(5)

    // Late playing event for same seq=5 or lower seq=4 MUST be dropped
    const afterSameSeq = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 5,
      state: 'playing',
      speaking: true,
      buffered_ms: 120,
    })
    expect(afterSameSeq.phase).toBe('interrupted')
    const afterOldSeq = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 4,
      state: 'playing',
      speaking: true,
      buffered_ms: 120,
    })
    expect(afterOldSeq.phase).toBe('interrupted')

    // Higher seq=6 proceeds normally, completes -> terminalUtteranceSeq=6, cannot be revived by seq=6 playing
    st = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 6,
      state: 'playing',
      speaking: true,
      buffered_ms: 90,
    })
    expect(st.phase).toBe('playing')
    expect(st.utteranceSeq).toBe(6)

    st = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 6,
      state: 'completed',
      speaking: false,
      buffered_ms: 0,
    })
    expect(st.phase).toBe('idle')
    expect(st.terminalUtteranceSeq).toBe(6)

    const revivedAfterCompleted = reduceVoiceTtsStateEvent(st, {
      session_id: 'h1',
      utterance_seq: 6,
      state: 'playing',
      speaking: true,
      buffered_ms: 50,
    })
    expect(revivedAfterCompleted.phase).toBe('idle')

    // 2) HiringStreamEvent::tts_state_changed follows exact same guard
    await act(async () => {
      await useAppStore.getState().startHiringSession({ roleIntent: 'Voice guard test', workspaceScopeId: null })
    })
    const sess = useAppStore.getState().hiringSession!
    const baseSlice = {
      hiringSession: sess,
      hiringPreStudyStep: null,
      hiringStreamingText: '',
      hiringStreamingTurnId: null,
      hiringPeerReviewLoading: false,
      hiringError: null,
      hiringTtsState: st,
    }
    const droppedStream = reduceHiringStreamEvent(baseSlice, {
      kind: 'tts_state_changed',
      hiring_id: sess.hiring_id,
      seq: 10,
      state: { kind: 'started', utterance_seq: 6, engine: 'doubao_tts3' },
    })
    expect(droppedStream).toBeNull()

    const acceptedStream = reduceHiringStreamEvent(baseSlice, {
      kind: 'tts_state_changed',
      hiring_id: sess.hiring_id,
      seq: 11,
      state: { kind: 'started', utterance_seq: 7, engine: 'doubao_tts3' },
    })
    expect(acceptedStream?.hiringTtsState?.phase).toBe('playing')
    expect(acceptedStream?.hiringTtsState?.utteranceSeq).toBe(7)
  })

  it('B3: interactive top-bar persona capsule switches to calm, Escape closes only popover, OfferConfirmCard inherits calm_mode, and candidate swap resets persona', async () => {
    await act(async () => {
      await useAppStore.getState().startHiringSession({ roleIntent: 'Rust systems engineer', workspaceScopeId: null })
    })
    await renderNode(<HiringDrawer />)

    const capsule = container!.querySelector<HTMLButtonElement>('[data-hiring-persona-capsule]')!
    expect(capsule).not.toBeNull()
    expect(capsule.getAttribute('data-persona-mode')).toBe('normal')

    // Open popover and test Escape closes ONLY popover (keeps HiringDrawer & interview stage open)
    await act(async () => {
      capsule.click()
    })
    expect(container!.querySelector('[data-slot="hiring-persona-popover"]')).not.toBeNull()
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(container!.querySelector('[data-slot="hiring-persona-popover"]')).toBeNull()
    expect(container!.querySelector('[data-slot="candidate-interview-stage"]')).not.toBeNull()

    // Reopen popover and switch to calm mode
    await act(async () => {
      capsule.click()
    })
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-persona-mode="calm"]')?.click()
    })
    expect(container!.querySelector('[data-hiring-persona-capsule]')?.getAttribute('data-persona-mode')).toBe('calm')

    // Open OfferConfirmCard -> inherits calm_mode: true
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hiring-offer-btn]')?.click()
    })
    const offerCalmSwitch = document.querySelector<HTMLButtonElement>('[data-persona-calm-switch="offer-persona"]')
    expect(offerCalmSwitch?.getAttribute('aria-checked')).toBe('true')
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-slot="hiring-offer-dialog"] button')?.click()
    })

    // Swap candidate -> resets persona capsule to new candidate's default persona (normal)
    await act(async () => {
      await useAppStore.getState().swapHiringCandidate({ negativeTags: ['style_mismatch'] })
    })
    expect(container!.querySelector('[data-hiring-persona-capsule]')?.getAttribute('data-persona-mode')).toBe('normal')
  })

  it('B4: HiringSuggestionCard under zh-CN renders localized Chinese title and summary with zero hardcoded English', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const detected = detectPassiveHiringSuggestion([
      {
        seq: 1,
        session_id: 's-zh',
        timestamp_ms: Date.now(),
        kind: {
          kind: 'user_message',
          text: '我们团队还缺一个懂 Rust 和安全审计的评审专家。',
          attachments: [],
          mentions: [],
        },
      },
    ])
    expect(detected).not.toBeNull()
    await renderNode(
      <HiringSuggestionCard suggestion={detected!} onStartInterview={() => {}} onDismiss={() => {}} />,
    )
    const titleText = container!.querySelector('[data-hiring-suggestion-title]')?.textContent ?? ''
    const summaryText = container!.querySelector('[data-hiring-suggestion-summary]')?.textContent ?? ''
    expect(titleText).toContain('安全评审')
    expect(summaryText).toContain('沙箱边界')
    expect(titleText).not.toContain('Reviewer')
    expect(summaryText).not.toContain('Focuses on')
  })

  it('N2/N3: SpeechOutputSection blocks invalid speaker_id client-side and TauriTransport rejects invalid W35 command via encodeClientFrame before invoking bridge', async () => {
    const commandSpy = vi.spyOn(demo, 'command')
    await renderNode(<SpeechOutputSection />)
    commandSpy.mockClear()

    const speakerInput = container!.querySelector<HTMLInputElement>('[data-speech-speaker-input]')!

    // 1) Plaintext credential in speaker_id -> inline error, blocks save & test
    await act(async () => {
      setInputValue(speakerInput, 'sk-live-secret-1234567890')
    })
    expect(container!.querySelector('[data-speech-speaker-error]')).not.toBeNull()
    const testBtn = container!.querySelector<HTMLButtonElement>('[data-speech-test-route-btn]')!
    expect(testBtn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      testBtn.click()
      speakerInput.dispatchEvent(new FocusEvent('blur', { bubbles: true }))
    })
    expect(commandSpy.mock.calls.filter(([req]) => req.op === 'save_speech_config')).toHaveLength(0)
    expect(commandSpy.mock.calls.filter(([req]) => req.op === 'test_speech_route')).toHaveLength(0)

    // 2) Control character in speaker_id -> inline error
    await act(async () => {
      setInputValue(speakerInput, 'valid_speaker\u0007bad')
    })
    expect(container!.querySelector('[data-speech-speaker-error]')).not.toBeNull()

    // 3) >128 bytes in speaker_id -> inline error
    await act(async () => {
      setInputValue(speakerInput, 'a'.repeat(129))
    })
    expect(container!.querySelector('[data-speech-speaker-error]')).not.toBeNull()

    // 4) N3: TauriTransport validates W35 commands via encodeClientFrame BEFORE bridge.invoke
    const invokeSpy = vi.fn()
    const bridge: TauriBridge = {
      invoke: invokeSpy as TauriBridge['invoke'],
      listen: async () => () => {},
    }
    const transport = new TauriTransport(bridge)
    await expect(
      transport.command({
        op: 'start_hiring_session',
        role_intent: '   ',
        workspace_scope_id: null,
        target_group_id: null,
        preferred_backend_id: null,
      }),
    ).rejects.toThrow()
    expect(invokeSpy).not.toHaveBeenCalled()
    await transport.dispose()
  })
})
