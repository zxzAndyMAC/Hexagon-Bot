// Wave 3.5 AI Virtual Employee Hiring & Real-Time Speech Output Store Slice (D40 <= 520L).
// Enforces: captured `client`, monotonic generation guards, single-flight locks,
// StrictMode-safe `StreamTopic::Hiring` + `hex://voice-tts-state` cleanup, CAS persona updates,
// stable `command_id` offer idempotency, and zero-residue teardown.
import type {
  HiringId,
  SpeechConfigView,
  SpeechCredentialProvider,
  SpeechProviderKeyEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { isHiringDraftUnfinished, makeStableOfferCommandId, normalizePersonaOverlay } from '@/lib/hiringHelpers'
import { normalizeProtocolError, type StreamSubscriptionHandle } from '@/transport'
import { abortActiveDictationControl } from './dictationMutex'
import {
  INITIAL_HIRING_TTS_STATE,
  makeInitialHiringSliceData,
  reduceBargeInTtsState,
  reduceHiringStreamEvent,
  reduceTurnAcceptedTtsState,
  reduceVoiceTtsStateEvent,
  type HiringSlice as BaseHiringSlice,
} from './hiringSliceTypes'
import type { W3Slice, W3SliceHost } from './w3Types'

export type {
  HiringEntryContext,
  HiringTtsPhase,
  HiringTtsUiState,
} from './hiringSliceTypes'

export type HiringSlice = BaseHiringSlice & {
  speechDeletingProvider: SpeechCredentialProvider | null
  deleteSpeechCredential: (provider: SpeechCredentialProvider) => Promise<boolean>
}

type SpeechConfigWithOptionalProviderKeys = SpeechConfigView & {
  provider_key_states?: SpeechProviderKeyEntry[]
}

function mergeDeletedProviderKeyEntries(
  existing: SpeechProviderKeyEntry[] | undefined,
  incoming: SpeechProviderKeyEntry[] | undefined,
  provider: SpeechCredentialProvider,
): SpeechProviderKeyEntry[] | undefined {
  const nextEntry: SpeechProviderKeyEntry =
    incoming?.find((e) => e.provider === provider) ?? {
      provider,
      key_state: { kind: 'missing' },
    }
  if (!existing && !incoming) return undefined
  const base = [...(existing ?? [])]
  const idx = base.findIndex((e) => e.provider === provider)
  if (idx >= 0) base[idx] = nextEntry
  else base.push(nextEntry)
  return base
}

function mergeDeletedSpeechCredentialConfig(
  current: SpeechConfigView | null,
  deletedConfig: SpeechConfigView,
  provider: SpeechCredentialProvider,
): SpeechConfigView {
  if (!current) return deletedConfig
  const curExt = current as SpeechConfigWithOptionalProviderKeys
  const delExt = deletedConfig as SpeechConfigWithOptionalProviderKeys
  const merged: SpeechConfigWithOptionalProviderKeys = {
    ...current,
    stt_provider_key_states: mergeDeletedProviderKeyEntries(
      curExt.stt_provider_key_states,
      delExt.stt_provider_key_states,
      provider,
    ),
  }
  if (curExt.provider_key_states !== undefined || delExt.provider_key_states !== undefined) {
    merged.provider_key_states = mergeDeletedProviderKeyEntries(
      curExt.provider_key_states,
      delExt.provider_key_states,
      provider,
    )
  }
  return merged
}

export function createHiringSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): HiringSlice {
  let hiringEpoch = 0
  let requestGen = 0
  let speechRefreshGen = 0
  let speechSaveGen = 0
  let speechTestGen = 0
  let inFlightOp: string | null = null
  const deletingSpeechProviders = new Set<SpeechCredentialProvider>()
  let hiringSub: StreamSubscriptionHandle | null = null
  let hiringSubId: HiringId | null = null
  let hiringSubClient: unknown = null
  let ttsUnlisten: (() => void) | null = null
  let ttsClient: unknown = null

  const detachTtsListener = () => {
    if (!ttsUnlisten) return
    const fn = ttsUnlisten
    ttsUnlisten = null
    ttsClient = null
    try { fn() } catch { /* ignore teardown */ }
  }

  const detachHiringSub = async () => {
    const sub = hiringSub
    hiringSub = null
    hiringSubId = null
    hiringSubClient = null
    if (sub) await sub.unsubscribe().catch(() => {})
  }

  const ensureTtsListener = async (epoch: number) => {
    const client = get().client
    if (ttsUnlisten && ttsClient === client) return
    detachTtsListener()
    if (!client.subscribeVoiceTtsState) return
    try {
      const unlisten = await client.subscribeVoiceTtsState((ev) => {
        if (get().client !== client || epoch !== hiringEpoch) return
        const curHiringId = get().hiringSession?.hiring_id
        if (curHiringId && ev.session_id !== curHiringId) return
        set((s) => ({ hiringTtsState: reduceVoiceTtsStateEvent(s.hiringTtsState, ev) }) as Partial<T>)
      })
      if (get().client !== client || epoch !== hiringEpoch) {
        unlisten()
        return
      }
      ttsUnlisten = unlisten
      ttsClient = client
    } catch {
      // Fail-closed: keep typing-only interview functional if native TTS bridge unavailable
    }
  }

  const ensureHiringSubscription = async (hiringId: HiringId, epoch: number) => {
    const client = get().client
    if (hiringSub && hiringSubId === hiringId && hiringSubClient === client) return
    await detachHiringSub()
    if (get().client !== client || epoch !== hiringEpoch) return
    await ensureTtsListener(epoch)
    try {
      const sub = await client.subscribe(
        { kind: 'hiring', hiring_id: hiringId },
        {
          onEvent: (payload) => {
            if (get().client !== client || epoch !== hiringEpoch) return
            if (payload.channel !== 'hiring_event') return
            set((s) => (reduceHiringStreamEvent(s, payload.event) ?? {}) as Partial<T>)
          },
        },
        { sinceSeq: null },
      )
      if (get().client !== client || epoch !== hiringEpoch) {
        await sub.unsubscribe().catch(() => {})
        return
      }
      hiringSub = sub
      hiringSubId = hiringId
      hiringSubClient = client
    } catch {
      // Non-fatal if stream unavailable
    }
  }

  const pushErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    const text = formatProtocolErrorMessage(pe)
    if (pe.code === 'user_cancelled') return { pe, text }
    get().pushToast({ tone: 'err', text, code: pe.code })
    return { pe, text }
  }

  const failOp = (client: unknown, epoch: number, err: unknown) => {
    if (get().client !== client || epoch !== hiringEpoch) return
    const { text } = pushErr(err)
    set({ hiringSubmitting: false, hiringError: text } as Partial<T>)
  }

  return {
    ...makeInitialHiringSliceData(),
    speechDeletingProvider: null,

    refreshActiveHiringSession: async () => {
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++requestGen
      set({ hiringLoading: true } as Partial<T>)
      try {
        const res = await client.query({ op: 'get_active_hiring_session' })
        if (get().client !== client || epoch !== hiringEpoch || gen !== requestGen) return null
        const session = res.op === 'active_hiring_session' ? (res.session ?? null) : null
        set({ hiringSession: session, hiringLoading: false } as Partial<T>)
        if (session) await ensureHiringSubscription(session.hiring_id, epoch)
        else await detachHiringSub()
        return session
      } catch {
        if (get().client === client && epoch === hiringEpoch) set({ hiringLoading: false } as Partial<T>)
        return null
      }
    },

    openHiringWithContext: (ctx = null) => {
      const hasRoleIntent = Boolean(ctx?.roleIntent?.trim())
      const sourceSuggestionKey = ctx?.sourceSessionId
        ? `${ctx.sourceSessionId}:${ctx.sourceSeq ?? 0}`
        : null
      set({
        hiringEntryContext: ctx,
        hiringSourceSuggestionKey: sourceSuggestionKey,
        hiringLastOfferedBot: null,
        hiringError: null,
        ...(hasRoleIntent ? { hiringDraftBannerDismissed: false } : {}),
      } as Partial<T>)
      const self = get() as unknown as { setActiveView?: (v: string) => void }
      self.setActiveView?.('hiring')
    },

    clearHiringEntryContext: () => set({ hiringEntryContext: null } as Partial<T>),
    clearHiringLastOfferedBot: () => set({ hiringLastOfferedBot: null } as Partial<T>),
    dismissHiringDraftBanner: () => set({ hiringDraftBannerDismissed: true } as Partial<T>),
    dismissHiringSuggestion: (sessionId) =>
      set((s) => ({
        dismissedHiringSuggestionsBySession: { ...s.dismissedHiringSuggestionsBySession, [sessionId]: true },
      }) as Partial<T>),

    startHiringSession: async (args) => {
      if (inFlightOp === 'start') return null
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++requestGen
      inFlightOp = 'start'
      set({
        ...makeInitialHiringSliceData(),
        hiringSession: get().hiringSession,
        hiringSourceSuggestionKey: get().hiringSourceSuggestionKey,
        speechConfig: get().speechConfig,
        speechRouteTestResult: get().speechRouteTestResult,
        speechDeletingProvider: get().speechDeletingProvider,
        dismissedHiringSuggestionsBySession: get().dismissedHiringSuggestionsBySession,
        hiringSubmitting: true,
      } as Partial<T>)
      try {
        const res = await client.command({
          op: 'start_hiring_session',
          role_intent: args.roleIntent.trim(),
          workspace_scope_id: args.workspaceScopeId ?? null,
          target_group_id: args.targetGroupId ?? null,
          preferred_backend_id: args.preferredBackendId ?? null,
        })
        if (get().client !== client || epoch !== hiringEpoch || gen !== requestGen) return null
        if (res.op === 'hiring_session_updated') {
          set({ hiringSession: res.session, hiringSubmitting: false, hiringDraftBannerDismissed: true } as Partial<T>)
          await ensureHiringSubscription(res.session.hiring_id, epoch)
          return res.session
        }
        set({ hiringSubmitting: false } as Partial<T>)
        return null
      } catch (err) {
        const pe = normalizeProtocolError(err)
        failOp(client, epoch, err)
        if (pe.code === 'conflict' && get().client === client && epoch === hiringEpoch) {
          await get().refreshActiveHiringSession()
        }
        return null
      } finally {
        if (inFlightOp === 'start') inFlightOp = null
      }
    },

    replaceHiringSession: async (args) => {
      if (inFlightOp === 'replace' || inFlightOp === 'start' || inFlightOp === 'cancel') return null
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++requestGen
      const existing = get().hiringSession
      inFlightOp = 'replace'
      set({ hiringSubmitting: true, hiringError: null } as Partial<T>)
      try {
        if (existing) {
          await abortActiveDictationControl()
          const hadHiringSub = Boolean(hiringSub && hiringSubId === existing.hiring_id)
          await detachHiringSub()
          const cancelRes = await client.command({
            op: 'cancel_hiring_session',
            hiring_id: existing.hiring_id,
            reason: 'user_cancelled',
          })
          if (get().client !== client || epoch !== hiringEpoch || gen !== requestGen) return null
          if (cancelRes.op !== 'hiring_session_closed') {
            if (hadHiringSub && get().hiringSession?.hiring_id === existing.hiring_id) {
              await ensureHiringSubscription(existing.hiring_id, epoch)
            }
            set({ hiringSubmitting: false } as Partial<T>)
            return null
          }
          detachTtsListener()
          set({
            ...makeInitialHiringSliceData(),
            hiringSourceSuggestionKey: get().hiringSourceSuggestionKey,
            speechConfig: get().speechConfig,
            speechRouteTestResult: get().speechRouteTestResult,
            speechDeletingProvider: get().speechDeletingProvider,
            dismissedHiringSuggestionsBySession: get().dismissedHiringSuggestionsBySession,
            hiringSubmitting: true,
          } as Partial<T>)
          const verifyRes = await client.query({ op: 'get_active_hiring_session' }).catch(() => null)
          if (get().client !== client || epoch !== hiringEpoch || gen !== requestGen) return null
          if (
            verifyRes &&
            verifyRes.op === 'active_hiring_session' &&
            verifyRes.session &&
            isHiringDraftUnfinished(verifyRes.session.state)
          ) {
            set({ hiringSession: verifyRes.session, hiringSubmitting: false } as Partial<T>)
            await ensureHiringSubscription(verifyRes.session.hiring_id, epoch)
            return null
          }
        }
        const startRes = await client.command({
          op: 'start_hiring_session',
          role_intent: args.roleIntent.trim(),
          workspace_scope_id: args.workspaceScopeId ?? null,
          target_group_id: args.targetGroupId ?? null,
          preferred_backend_id: args.preferredBackendId ?? null,
        })
        if (get().client !== client || epoch !== hiringEpoch || gen !== requestGen) return null
        if (startRes.op === 'hiring_session_updated') {
          set({
            hiringSession: startRes.session,
            hiringSubmitting: false,
            hiringDraftBannerDismissed: true,
            hiringError: null,
          } as Partial<T>)
          await ensureHiringSubscription(startRes.session.hiring_id, epoch)
          return startRes.session
        }
        set({ hiringSubmitting: false } as Partial<T>)
        return null
      } catch (err) {
        const pe = normalizeProtocolError(err)
        failOp(client, epoch, err)
        if (get().client === client && epoch === hiringEpoch) {
          if (pe.code === 'conflict') {
            await get().refreshActiveHiringSession()
          } else if (existing && get().hiringSession?.hiring_id === existing.hiring_id) {
            await ensureHiringSubscription(existing.hiring_id, epoch)
          }
        }
        return null
      } finally {
        if (inFlightOp === 'replace') inFlightOp = null
      }
    },

    sendHiringInterviewTurn: async (args) => {
      const session = get().hiringSession
      if (!session || inFlightOp === 'turn') return false
      const trimmed = args.text.trim()
      if (!trimmed) return false
      const client = get().client
      const epoch = hiringEpoch
      inFlightOp = 'turn'
      set({ hiringSubmitting: true, hiringError: null } as Partial<T>)
      try {
        await ensureHiringSubscription(session.hiring_id, epoch)
        const res = await client.command({
          op: 'send_interview_turn',
          hiring_id: session.hiring_id,
          text: trimmed,
          voice_audio_token: args.voiceAudioToken ?? null,
          speak_reply: Boolean(args.speakReply),
        })
        if (get().client !== client || epoch !== hiringEpoch) return false
        if (res.op === 'interview_turn_accepted') {
          const cur = get().hiringSession
          if (cur && cur.hiring_id === session.hiring_id) {
            set({
              hiringSession: {
                ...cur,
                interview_turns: [
                  ...(cur.interview_turns ?? []),
                  { turn_id: `u_${res.turn_id}`, role: 'user', text: trimmed, interrupted: false, created_at_ms: Date.now() },
                ],
              },
              hiringSubmitting: false,
              hiringTtsState: args.speakReply
                ? reduceTurnAcceptedTtsState(get().hiringTtsState, res.utterance_seq)
                : get().hiringTtsState,
            } as Partial<T>)
          } else {
            set({ hiringSubmitting: false } as Partial<T>)
          }
          return true
        }
        set({ hiringSubmitting: false } as Partial<T>)
        return false
      } catch (err) {
        failOp(client, epoch, err)
        return false
      } finally {
        if (inFlightOp === 'turn') inFlightOp = null
      }
    },

    swapHiringCandidate: async (args) => {
      const session = get().hiringSession
      if (!session || inFlightOp === 'swap') return null
      const client = get().client
      const epoch = hiringEpoch
      inFlightOp = 'swap'
      set({ hiringSubmitting: true, hiringError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'swap_hiring_candidate',
          hiring_id: session.hiring_id,
          negative_tags: args.negativeTags ?? [],
          note: args.note ?? null,
        })
        if (get().client !== client || epoch !== hiringEpoch) return null
        if (res.op === 'hiring_session_updated') {
          set({
            hiringSession: res.session,
            hiringSubmitting: false,
            hiringStreamingText: '',
            hiringStreamingTurnId: null,
            hiringTtsState: { ...INITIAL_HIRING_TTS_STATE },
          } as Partial<T>)
          return res.session
        }
        set({ hiringSubmitting: false } as Partial<T>)
        return null
      } catch (err) {
        failOp(client, epoch, err)
        return null
      } finally {
        if (inFlightOp === 'swap') inFlightOp = null
      }
    },

    requestHiringPeerReview: async (args) => {
      const session = get().hiringSession
      if (!session || inFlightOp === 'peer_review' || args.reviewerBotIds.length === 0) return false
      const client = get().client
      const epoch = hiringEpoch
      inFlightOp = 'peer_review'
      set({ hiringPeerReviewLoading: true, hiringError: null } as Partial<T>)
      try {
        await ensureHiringSubscription(session.hiring_id, epoch)
        const res = await client.command({
          op: 'request_hiring_peer_review',
          hiring_id: session.hiring_id,
          reviewer_bot_ids: args.reviewerBotIds.slice(0, 3),
          focus_question: args.focusQuestion ?? null,
        })
        if (get().client !== client || epoch !== hiringEpoch) return false
        if (res.op === 'hiring_peer_review_started') {
          set((s) => ({
            hiringSession: s.hiringSession ? { ...s.hiringSession, state: 'peer_reviewing' } : null,
          }) as Partial<T>)
          return true
        }
        set({ hiringPeerReviewLoading: false } as Partial<T>)
        return false
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) {
          const { text } = pushErr(err)
          set({ hiringPeerReviewLoading: false, hiringError: text } as Partial<T>)
        }
        return false
      } finally {
        if (inFlightOp === 'peer_review') inFlightOp = null
      }
    },

    extendHiringOffer: async (args) => {
      const session = get().hiringSession
      if (!session || inFlightOp === 'offer') return null
      const client = get().client
      const epoch = hiringEpoch
      inFlightOp = 'offer'
      set({ hiringSubmitting: true, hiringError: null } as Partial<T>)
      const commandId =
        args.commandId ?? makeStableOfferCommandId(session.hiring_id, session.current_candidate?.candidate_id)
      try {
        const res = await client.command({
          op: 'extend_hiring_offer',
          command_id: commandId,
          hiring_id: session.hiring_id,
          display_name: args.displayName ?? null,
          work_soul_override: args.workSoulOverride ?? null,
          persona: args.persona !== undefined ? (args.persona ? normalizePersonaOverlay(args.persona) : null) : null,
          target_group_id: args.targetGroupId ?? null,
          fallback_chain_id: args.fallbackChainId ?? null,
          capability_overrides: args.capabilityOverrides ?? [],
          import_interview_summary: Boolean(args.importInterviewSummary),
        })
        if (get().client !== client || epoch !== hiringEpoch) return null
        if (res.op === 'hiring_offer_accepted') {
          await detachHiringSub()
          detachTtsListener()
          await abortActiveDictationControl()
          const sourceKey = get().hiringSourceSuggestionKey
          set((s) => ({
            bots: [...s.bots.filter((b) => b.bot_id !== res.bot.bot_id), res.bot],
            groups: res.group ? s.groups.map((g) => (g.group_id === res.group?.group_id ? res.group : g)) : s.groups,
            hiringSession: null,
            hiringLastOfferedBot: res.bot,
            hiringSourceSuggestionKey: null,
            ...(sourceKey
              ? {
                  dismissedHiringSuggestionsBySession: {
                    ...s.dismissedHiringSuggestionsBySession,
                    [sourceKey]: true,
                  },
                }
              : {}),
            hiringSubmitting: false,
            hiringPeerReviewOpen: false,
            hiringTtsState: { ...INITIAL_HIRING_TTS_STATE },
          }) as Partial<T>)
          if (get().client === client && epoch === hiringEpoch) {
            const chainsRes = await client.query({ op: 'list_fallback_chains' }).catch(() => null)
            if (
              get().client === client &&
              epoch === hiringEpoch &&
              chainsRes &&
              chainsRes.op === 'fallback_chain_list'
            ) {
              set({ fallbackChains: chainsRes.chains } as Partial<T>)
            }
          }
          return res.bot
        }
        set({ hiringSubmitting: false } as Partial<T>)
        return null
      } catch (err) {
        failOp(client, epoch, err)
        return null
      } finally {
        if (inFlightOp === 'offer') inFlightOp = null
      }
    },

    cancelHiringSession: async (reason = 'user_cancelled') => {
      const session = get().hiringSession
      if (!session || inFlightOp === 'cancel') return false
      const client = get().client
      const epoch = hiringEpoch
      inFlightOp = 'cancel'
      set({ hiringSubmitting: true } as Partial<T>)
      try {
        await abortActiveDictationControl()
        const hadHiringSub = Boolean(hiringSub && hiringSubId === session.hiring_id)
        await detachHiringSub()
        const res = await client.command({ op: 'cancel_hiring_session', hiring_id: session.hiring_id, reason })
        if (get().client !== client || epoch !== hiringEpoch) return false
        if (res.op !== 'hiring_session_closed') {
          if (hadHiringSub && get().hiringSession?.hiring_id === session.hiring_id) {
            await ensureHiringSubscription(session.hiring_id, epoch)
          }
          set({ hiringSubmitting: false } as Partial<T>)
          return false
        }
        detachTtsListener()
        set({
          ...makeInitialHiringSliceData(),
          speechConfig: get().speechConfig,
          speechRouteTestResult: get().speechRouteTestResult,
          speechDeletingProvider: get().speechDeletingProvider,
          dismissedHiringSuggestionsBySession: get().dismissedHiringSuggestionsBySession,
        } as Partial<T>)
        return true
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) {
          if (get().hiringSession?.hiring_id === session.hiring_id) {
            await ensureHiringSubscription(session.hiring_id, epoch)
          }
          pushErr(err)
          set({ hiringSubmitting: false } as Partial<T>)
        }
        return false
      } finally {
        if (inFlightOp === 'cancel') inFlightOp = null
      }
    },

    updateBotPersona: async (args) => {
      const client = get().client
      const epoch = hiringEpoch
      try {
        const res = await client.command({
          op: 'update_bot_persona',
          bot_id: args.botId,
          expected_persona_rev: args.expectedPersonaRev ?? null,
          persona: args.persona ? normalizePersonaOverlay(args.persona) : null,
        })
        if (get().client !== client || epoch !== hiringEpoch) return null
        if (res.op === 'bot_updated') {
          set({ bots: get().bots.map((b) => (b.bot_id === res.bot.bot_id ? res.bot : b)) } as Partial<T>)
          return res.bot
        }
        return null
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) pushErr(err)
        return null
      }
    },

    triggerHiringBargeIn: async () => {
      const session = get().hiringSession
      if (!session) return false
      const client = get().client
      const epoch = hiringEpoch
      const seq = get().hiringTtsState.utteranceSeq
      set((s) => ({ hiringTtsState: reduceBargeInTtsState(s.hiringTtsState) }) as Partial<T>)
      try {
        if (client.bargeInInterruptVoice) {
          await client.bargeInInterruptVoice({ sessionId: session.hiring_id, utteranceSeq: seq })
        } else {
          await client.command({ op: 'cancel_voice_synthesis', session_id: session.hiring_id, utterance_seq: seq }).catch(() => {})
        }
        return get().client === client && epoch === hiringEpoch
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            hiringTtsState: {
              ...s.hiringTtsState,
              phase: 'error',
              speaking: false,
              diagnosticCode: 'audio_device_unavailable',
              message: formatProtocolErrorMessage(pe),
            },
          }) as Partial<T>)
        }
        return false
      }
    },

    setHiringPeerReviewOpen: (open) => set({ hiringPeerReviewOpen: open } as Partial<T>),
    clearHiringTtsError: () =>
      set((s) => ({
        hiringTtsState: s.hiringTtsState.phase === 'error' ? { ...INITIAL_HIRING_TTS_STATE } : s.hiringTtsState,
      }) as Partial<T>),

    refreshSpeechConfig: async () => {
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++speechRefreshGen
      set({ speechConfigLoading: true } as Partial<T>)
      try {
        const res = await client.query({ op: 'get_speech_config' })
        if (get().client !== client || epoch !== hiringEpoch || gen !== speechRefreshGen) return null
        const cfg = res.op === 'speech_config' ? res.config : null
        set({ speechConfig: cfg, speechConfigLoading: false } as Partial<T>)
        return cfg
      } catch {
        if (get().client === client && epoch === hiringEpoch && gen === speechRefreshGen) {
          set({ speechConfigLoading: false } as Partial<T>)
        }
        return null
      }
    },

    enrollSpeechCredential: async (provider) => {
      if (get().speechEnrollingProvider || deletingSpeechProviders.has(provider)) return null
      const client = get().client
      const epoch = hiringEpoch
      if (!client.enrollSpeechCredential) {
        set({ speechEnrollingProvider: null } as Partial<T>)
        get().pushToast({ tone: 'err', text: i18n.t('speech.enrollDesktopOnly'), code: 'unsupported_platform' })
        return null
      }
      set({ speechEnrollingProvider: provider } as Partial<T>)
      try {
        const prep = await client.command({ op: 'prepare_speech_credential', provider })
        if (get().client !== client || epoch !== hiringEpoch || prep.op !== 'speech_credential_prepared') {
          if (get().client === client && epoch === hiringEpoch) set({ speechEnrollingProvider: null } as Partial<T>)
          return null
        }
        let enrolled: Awaited<ReturnType<NonNullable<typeof client.enrollSpeechCredential>>>
        try {
          get().beginNativePrompt()
          enrolled = await client.enrollSpeechCredential({ provider, challengeId: prep.challenge.challenge_id })
        } finally {
          get().endNativePrompt()
        }
        if (get().client !== client || epoch !== hiringEpoch) return null
        const saveGen = ++speechSaveGen
        const saved = await client.command({ op: 'save_speech_config', receipt_id: enrolled.credential_receipt_id, patch: {} })
        if (get().client !== client || epoch !== hiringEpoch) return null
        set({
          speechConfig: saved.op === 'speech_config_saved' && saveGen === speechSaveGen ? saved.config : get().speechConfig,
          speechEnrollingProvider: null,
        } as Partial<T>)
        return enrolled.fingerprint_redacted
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) {
          set({ speechEnrollingProvider: null } as Partial<T>)
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') pushErr(pe)
        }
        return null
      }
    },

    deleteSpeechCredential: async (provider) => {
      if (deletingSpeechProviders.has(provider) || get().speechEnrollingProvider === provider) return false
      const client = get().client
      const epoch = hiringEpoch
      const delGen = ++speechSaveGen
      speechRefreshGen += 1
      deletingSpeechProviders.add(provider)
      set({ speechDeletingProvider: provider } as Partial<T>)
      try {
        const res = await client.command({ op: 'delete_speech_credential', provider })
        if (get().client !== client || epoch !== hiringEpoch) return false
        if (res.op === 'speech_credential_deleted') {
          speechRefreshGen += 1
          const concurrentSave = delGen !== speechSaveGen
          const nextConfig = concurrentSave
            ? mergeDeletedSpeechCredentialConfig(get().speechConfig, res.config, provider)
            : res.config
          set({
            speechConfig: nextConfig,
            speechRouteTestResult: null,
          } as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('voice.credentialRemovedToast') })
          if (concurrentSave) {
            void get().refreshSpeechConfig()
          }
          await get().refreshSttModels().catch(() => [])
          return true
        }
        return false
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch) pushErr(err)
        return false
      } finally {
        deletingSpeechProviders.delete(provider)
        if (get().client === client && epoch === hiringEpoch) {
          const next = deletingSpeechProviders.values().next().value ?? null
          set({ speechDeletingProvider: next } as Partial<T>)
        }
      }
    },

    saveSpeechConfig: async (patch, receiptId = null) => {
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++speechSaveGen
      set({ speechConfigSaving: true } as Partial<T>)
      try {
        const res = await client.command({ op: 'save_speech_config', receipt_id: receiptId, patch })
        if (get().client !== client || epoch !== hiringEpoch || gen !== speechSaveGen) return null
        if (res.op === 'speech_config_saved') {
          set({ speechConfig: res.config, speechConfigSaving: false } as Partial<T>)
          return res.config
        }
        set({ speechConfigSaving: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch && gen === speechSaveGen) {
          pushErr(err)
          set({ speechConfigSaving: false } as Partial<T>)
        }
        return null
      }
    },

    testSpeechRoute: async (args) => {
      const client = get().client
      const epoch = hiringEpoch
      const gen = ++speechTestGen
      set({ speechRouteTestLoading: true } as Partial<T>)
      try {
        const res = await client.command({
          op: 'test_speech_route',
          kind: args.kind,
          tts_resource_id: args.ttsResourceId ?? null,
          speaker_id: args.speakerId ?? null,
        })
        if (get().client !== client || epoch !== hiringEpoch || gen !== speechTestGen) return null
        if (res.op === 'speech_route_tested') {
          set({ speechRouteTestResult: res.result, speechRouteTestLoading: false } as Partial<T>)
          return res.result
        }
        set({ speechRouteTestLoading: false } as Partial<T>)
        return null
      } catch (err) {
        if (get().client === client && epoch === hiringEpoch && gen === speechTestGen) {
          pushErr(err)
          set({ speechRouteTestLoading: false } as Partial<T>)
        }
        return null
      }
    },

    cancelVoiceSynthesis: async (sessionId, utteranceSeq) => {
      await get().client.command({ op: 'cancel_voice_synthesis', session_id: sessionId, utterance_seq: utteranceSeq }).catch(() => {})
    },

    resetHiringTransient: async () => {
      hiringEpoch += 1
      requestGen += 1
      speechRefreshGen += 1
      speechSaveGen += 1
      speechTestGen += 1
      inFlightOp = null
      deletingSpeechProviders.clear()
      detachTtsListener()
      await detachHiringSub()
      await abortActiveDictationControl()
      set({
        ...makeInitialHiringSliceData(),
        speechDeletingProvider: null,
      } as Partial<T>)
    },
  }
}
