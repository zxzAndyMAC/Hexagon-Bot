// D42-1 + W33A Daily Usability & Honest Live Steer Slice:
// Per-session queued messages while streaming, auto-relay on completion,
// real `SteerTurn` live steering with authoritative 4-state disposition (zero silent resend on `unknown`),
// explicit `interruptAndRequeueQueued` for `cancel_and_requeue` backends,
// automatic localStorage unsent draft persistence, prompt history, and Stash/Restore Draft.
import {
  MAX_STEER_ATTACHMENT_TOKENS,
  MAX_STEER_TEXT_BYTES,
  type AttachmentToken,
  type BotId,
  type SessionId,
  type SteerDisposition,
  type StreamDeltaEvent,
  type TurnId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { normalizeProtocolError } from '@/transport'
import { readW3Storage, writeW3Storage } from './storage'
import type { ComposerQueueSlice, QueuedComposerMessage, SteerOutcomeRecord, W3Slice, W3SliceHost } from './w3Types'

const MAX_PROMPT_HISTORY_PER_SESSION = 50
const PERSISTED_DRAFTS_KEY = 'persistedSessionDrafts'
const PROMPT_HISTORY_KEY = 'promptHistoryBySession'
const STASHED_DRAFTS_KEY = 'stashedDraftBySession'

const utf8Encoder = new TextEncoder()
function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).length
}

export function readPersistedDrafts(): Record<SessionId, string> {
  return readW3Storage<Record<SessionId, string>>(PERSISTED_DRAFTS_KEY, {})
}

export function writePersistedDraft(sessionId: SessionId, text: string): void {
  const all = readPersistedDrafts()
  if (text.length > 0) {
    all[sessionId] = text
  } else {
    delete all[sessionId]
  }
  writeW3Storage(PERSISTED_DRAFTS_KEY, all)
}

export function createComposerQueueSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ComposerQueueSlice {
  let qSeq = 0
  const inFlightQueueDispatch = new Set<SessionId>()
  const completedTurnWhileSteeringBySession = new Map<SessionId, TurnId>()
  const nextQueueId = () => {
    qSeq += 1
    return `qmsg_${Date.now()}_${qSeq}`
  }

  return {
    queuedMessagesBySession: {},
    promptHistoryBySession: readW3Storage<Record<SessionId, string[]>>(PROMPT_HISTORY_KEY, {}),
    promptHistoryCursorBySession: {},
    stashedDraftBySession: readW3Storage<Record<SessionId, string | null>>(STASHED_DRAFTS_KEY, {}),
    lastSteerOutcomeBySession: {},
    steeringInFlightBySession: {},

    isQueueDispatchInFlight: (sessionId: SessionId) =>
      inFlightQueueDispatch.has(sessionId) || Boolean(get().steeringInFlightBySession[sessionId]),

    markTurnCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => {
      if (get().steeringInFlightBySession[sessionId]) {
        completedTurnWhileSteeringBySession.set(sessionId, turnId)
      }
    },

    consumeCompletedWhileSteering: (sessionId: SessionId, turnId: TurnId) => {
      const recorded = completedTurnWhileSteeringBySession.get(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      return recorded === turnId
    },

    clearCompletedWhileSteering: (sessionId: SessionId) => {
      completedTurnWhileSteeringBySession.delete(sessionId)
    },

    clearQueueDispatchGuards: () => {
      inFlightQueueDispatch.clear()
      completedTurnWhileSteeringBySession.clear()
    },

    resetComposerQueueTransient: () => {
      inFlightQueueDispatch.clear()
      completedTurnWhileSteeringBySession.clear()
      set({
        lastSteerOutcomeBySession: {},
        steeringInFlightBySession: {},
      } as Partial<T>)
    },

    enqueueComposerMessage: (sessionId: SessionId, text: string, mentions: BotId[] = []) => {
      const trimmed = text.trim()
      if (!trimmed) return null
      const item: QueuedComposerMessage = {
        id: nextQueueId(),
        sessionId,
        text: trimmed,
        mentions: [...mentions],
        createdAtMs: Date.now(),
      }
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: [...(s.queuedMessagesBySession[sessionId] ?? []), item],
        },
      }) as Partial<T>)
      get().setSessionDraft(sessionId, '')
      return item
    },

    removeQueuedMessage: (sessionId: SessionId, id: string) => {
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
      }) as Partial<T>)
    },

    editQueuedMessage: (sessionId: SessionId, id: string) => {
      const list = get().queuedMessagesBySession[sessionId] ?? []
      const target = list.find((m) => m.id === id)
      if (!target) return null
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
      }) as Partial<T>)
      get().setSessionDraft(sessionId, target.text)
      return target.text
    },

    relayNextQueuedMessage: async (sessionId: SessionId) => {
      if (inFlightQueueDispatch.has(sessionId) || get().steeringInFlightBySession[sessionId]) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      if (list.length === 0) return false
      const [head, ...rest] = list
      const client = get().client
      inFlightQueueDispatch.add(sessionId)
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: rest,
        },
      }) as Partial<T>)
      try {
        const ok = await get().sendMessage(sessionId, head.text, head.mentions, { isolateComposer: true })
        if (get().client !== client) return false
        if (!ok) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [head, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          get().pushToast({ tone: 'err', text: i18n.t('chat.queuedRelayFailed') })
          return false
        }
        return true
      } finally {
        inFlightQueueDispatch.delete(sessionId)
      }
    },

    steerActiveTurn: async (
      sessionId: SessionId,
      turnId: TurnId,
      text: string,
      opts?: { queueItemId?: string; attachmentTokens?: AttachmentToken[] },
    ): Promise<SteerDisposition | null> => {
      if (get().steeringInFlightBySession[sessionId] || inFlightQueueDispatch.has(sessionId)) return null
      const trimmed = text.trim()
      if (!trimmed) return null
      if (trimmed.startsWith('/')) {
        get().pushToast({ tone: 'err', text: i18n.t('composerQueue.steerSlashForbidden') })
        return null
      }
      if (utf8ByteLength(trimmed) > MAX_STEER_TEXT_BYTES) {
        get().pushToast({
          tone: 'err',
          text: i18n.t('composerQueue.steerTooLarge', { maxBytes: MAX_STEER_TEXT_BYTES }),
        })
        return null
      }
      const attachmentTokens = opts?.attachmentTokens ?? []
      if (attachmentTokens.length > MAX_STEER_ATTACHMENT_TOKENS) {
        get().pushToast({
          tone: 'err',
          text: i18n.t('composerQueue.steerTooManyAttachments', { max: MAX_STEER_ATTACHMENT_TOKENS }),
        })
        return null
      }

      const client = get().client
      inFlightQueueDispatch.add(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      let resolvedDisposition: SteerDisposition | null = null
      set((s) => ({
        steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: true },
      }) as Partial<T>)

      try {
        const res = await client.command({
          op: 'steer_turn',
          session_id: sessionId,
          turn_id: turnId,
          text: trimmed,
          ...(attachmentTokens.length > 0 ? { attachment_tokens: attachmentTokens } : {}),
        })
        if (get().client !== client) return null
        if (res.op !== 'turn_steered') return null

        resolvedDisposition = res.disposition
        const outcome: SteerOutcomeRecord = {
          turnId: res.turn_id,
          disposition: res.disposition,
          preview: trimmed.slice(0, 120),
          reason: res.reason ?? null,
          updatedAtMs: Date.now(),
        }
        const queueItemId = opts?.queueItemId
        // Honest disposition routing:
        // - `injected` / `interrupted_for_requeue`: remove from queue (delivered or superseded).
        // - `queued_after_active`: keep in queue so normal turn-completion drain sends it once.
        // - `unknown`: MUST remove from auto-drain queue to prevent duplicate silent resend!
        const shouldRemoveQueued =
          Boolean(queueItemId) &&
          (res.disposition === 'injected' ||
            res.disposition === 'unknown' ||
            res.disposition === 'interrupted_for_requeue')

        set((s) => ({
          lastSteerOutcomeBySession: {
            ...s.lastSteerOutcomeBySession,
            [sessionId]: outcome,
          },
          ...(shouldRemoveQueued
            ? {
                queuedMessagesBySession: {
                  ...s.queuedMessagesBySession,
                  [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== queueItemId),
                },
              }
            : {}),
        }) as Partial<T>)
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: pe.message, code: pe.code })
          }
        }
      } finally {
        inFlightQueueDispatch.delete(sessionId)
        if (get().client === client) {
          set((s) => ({
            steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: false },
          }) as Partial<T>)
        }
      }

      // Always consume the turn-completion marker recorded while steering was in flight,
      // and drain ONLY when this exact turn completed cleanly and disposition is safe (`queued_after_active`/`injected`).
      const turnCompletedWhileSteering = get().consumeCompletedWhileSteering(sessionId, turnId)
      if (
        get().client === client &&
        turnCompletedWhileSteering &&
        !get().liveTurns[sessionId] &&
        (get().queuedMessagesBySession[sessionId]?.length ?? 0) > 0 &&
        (resolvedDisposition === 'queued_after_active' || resolvedDisposition === 'injected') &&
        !inFlightQueueDispatch.has(sessionId)
      ) {
        void get().relayNextQueuedMessage(sessionId)
      }

      return resolvedDisposition
    },

    interruptAndRequeueQueued: async (sessionId: SessionId, id: string) => {
      if (inFlightQueueDispatch.has(sessionId) || get().steeringInFlightBySession[sessionId]) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      const target = list.find((m) => m.id === id)
      if (!target) return false
      const client = get().client
      inFlightQueueDispatch.add(sessionId)
      completedTurnWhileSteeringBySession.delete(sessionId)
      // Remove chosen item from queue and lock controls first so turn completion won't double-send it.
      set((s) => ({
        steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: true },
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
      }) as Partial<T>)
      try {
        const cancelled = await get().cancelActiveTurn(sessionId)
        if (get().client !== client) return false
        if (!cancelled) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [target, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          return false
        }
        const ok = await get().sendMessage(sessionId, target.text, target.mentions, { isolateComposer: true })
        if (get().client !== client) return false
        if (!ok) {
          set((s) => ({
            queuedMessagesBySession: {
              ...s.queuedMessagesBySession,
              [sessionId]: [target, ...(s.queuedMessagesBySession[sessionId] ?? [])],
            },
          }) as Partial<T>)
          get().pushToast({ tone: 'err', text: i18n.t('chat.queuedRelayFailed') })
          return false
        }
        return true
      } finally {
        inFlightQueueDispatch.delete(sessionId)
        completedTurnWhileSteeringBySession.delete(sessionId)
        if (get().client === client) {
          set((s) => ({
            steeringInFlightBySession: { ...s.steeringInFlightBySession, [sessionId]: false },
          }) as Partial<T>)
        }
      }
    },

    recordTurnSteeredEvent: (delta: Extract<StreamDeltaEvent, { kind: 'turn_steered' }>) => {
      set((s) => {
        const prev = s.lastSteerOutcomeBySession[delta.session_id]
        return {
          lastSteerOutcomeBySession: {
            ...s.lastSteerOutcomeBySession,
            [delta.session_id]: {
              turnId: delta.turn_id,
              disposition: delta.disposition,
              preview: delta.preview,
              reason: prev && prev.turnId === delta.turn_id ? prev.reason : null,
              updatedAtMs: delta.timestamp_ms,
            },
          },
        } as Partial<T>
      })
    },

    dismissSteerOutcome: (sessionId: SessionId) => {
      if (!get().lastSteerOutcomeBySession[sessionId]) return
      set((s) => ({
        lastSteerOutcomeBySession: {
          ...s.lastSteerOutcomeBySession,
          [sessionId]: null,
        },
      }) as Partial<T>)
    },

    recordSentPrompt: (sessionId: SessionId, text: string) => {
      const trimmed = text.trim()
      if (!trimmed) return
      set((s) => {
        const prev = s.promptHistoryBySession[sessionId] ?? []
        const deduped = prev[prev.length - 1] === trimmed ? prev : [...prev, trimmed].slice(-MAX_PROMPT_HISTORY_PER_SESSION)
        const nextMap = { ...s.promptHistoryBySession, [sessionId]: deduped }
        writeW3Storage(PROMPT_HISTORY_KEY, nextMap)
        return {
          promptHistoryBySession: nextMap,
          promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: -1 },
        } as Partial<T>
      })
    },

    navigatePromptHistory: (sessionId: SessionId, direction: 'up' | 'down') => {
      const state = get()
      const history = state.promptHistoryBySession[sessionId] ?? []
      if (history.length === 0) return null
      const curCursor = state.promptHistoryCursorBySession[sessionId] ?? -1

      let nextCursor: number
      if (direction === 'up') {
        nextCursor = curCursor === -1 ? history.length - 1 : Math.max(0, curCursor - 1)
      } else {
        if (curCursor === -1) return null
        nextCursor = curCursor + 1 >= history.length ? -1 : curCursor + 1
      }

      const nextText = nextCursor === -1 ? '' : history[nextCursor] ?? ''
      set((s) => ({
        promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: nextCursor },
      }) as Partial<T>)
      state.setSessionDraft(sessionId, nextText)
      return nextText
    },

    resetPromptHistoryCursor: (sessionId: SessionId) => {
      if ((get().promptHistoryCursorBySession[sessionId] ?? -1) === -1) return
      set((s) => ({
        promptHistoryCursorBySession: { ...s.promptHistoryCursorBySession, [sessionId]: -1 },
      }) as Partial<T>)
    },

    toggleStashDraft: (sessionId: SessionId) => {
      const state = get()
      const currentDraft = state.draftsBySession[sessionId] ?? ''
      const stashed = state.stashedDraftBySession[sessionId] ?? null

      if (currentDraft.trim().length > 0) {
        const nextStashed = { ...state.stashedDraftBySession, [sessionId]: currentDraft }
        writeW3Storage(STASHED_DRAFTS_KEY, nextStashed)
        set({ stashedDraftBySession: nextStashed } as Partial<T>)
        state.setSessionDraft(sessionId, stashed ?? '')
        return 'stashed'
      }

      if (stashed && stashed.trim().length > 0) {
        const nextStashed = { ...state.stashedDraftBySession, [sessionId]: null }
        writeW3Storage(STASHED_DRAFTS_KEY, nextStashed)
        set({ stashedDraftBySession: nextStashed } as Partial<T>)
        state.setSessionDraft(sessionId, stashed)
        return 'restored'
      }

      return 'noop'
    },
  }
}
