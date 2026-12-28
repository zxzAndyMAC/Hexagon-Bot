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
import { composeOutgoingMessage } from '@/lib/markdownComposer'
import { normalizeProtocolError } from '@/transport'
import {
  createDraftPersistenceHandlers,
  readPersistedDrafts,
  writePersistedDraft,
} from './draftPersistence'
import { readW3Storage, writeW3Storage } from './storage'
import type { ComposerQueueSlice, ComposerSendSnapshot, QueuedComposerMessage, SteerOutcomeRecord, W3Slice, W3SliceHost } from './w3Types'

export { readPersistedDrafts, writePersistedDraft }

const MAX_PROMPT_HISTORY_PER_SESSION = 50
const PROMPT_HISTORY_KEY = 'promptHistoryBySession'

const utf8Encoder = new TextEncoder()
function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).length
}

export function createComposerQueueSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ComposerQueueSlice {
  let qSeq = 0
  const inFlightQueueDispatch = new Set<SessionId>()
  const activeSendLockBySession = new Set<SessionId>()
  const completedTurnWhileSteeringBySession = new Map<SessionId, TurnId>()
  const nextQueueId = () => {
    qSeq += 1
    return `qmsg_${Date.now()}_${qSeq}`
  }
  const draftHandlers = createDraftPersistenceHandlers(set, get)

  return {
    queuedMessagesBySession: {},
    promptHistoryBySession: readW3Storage<Record<SessionId, string[]>>(PROMPT_HISTORY_KEY, {}),
    promptHistoryCursorBySession: {},
    stashedDraftBySession: {},
    stashedAttachmentsBySession: {},
    stashedRichAttachmentsBySession: {},
    stashedPastedSnippetsBySession: {},
    draftSaveWarningBySession: {},
    draftRevisionBySession: {},
    draftConflictBySession: {},
    lastSteerOutcomeBySession: {},
    steeringInFlightBySession: {},
    ...draftHandlers,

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
      activeSendLockBySession.clear()
      completedTurnWhileSteeringBySession.clear()
    },

    resetComposerQueueTransient: () => {
      inFlightQueueDispatch.clear()
      activeSendLockBySession.clear()
      completedTurnWhileSteeringBySession.clear()
      draftHandlers.resetDraftPersistenceTransient()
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

    submitComposerMessage: async (sessionId: SessionId, opts?: { explicitText?: string; mentions?: BotId[] }) => {
      // INV-V44-07: Synchronously snapshot composer state BEFORE any `await` and read authoritative
      // store busy state (never stale React closures) so turn-boundary Enter never loses input.
      const s = get()
      const explicitText = opts?.explicitText
      const mentions = opts?.mentions ?? []
      const rawDraft = explicitText === undefined ? (s.draftsBySession[sessionId] ?? '') : explicitText
      const snippets = explicitText === undefined ? [...(s.pastedSnippetsBySession[sessionId] ?? [])] : []
      const attachments = explicitText === undefined ? [...(s.attachmentsBySession[sessionId] ?? [])] : []
      const richAttachments = explicitText === undefined ? [...(s.richAttachmentsBySession?.[sessionId] ?? [])] : []
      const hasSendableRich = richAttachments.some((a) => !a.missingOnDisk)
      const composedText =
        explicitText !== undefined
          ? explicitText.trim()
          : snippets.length > 0
            ? composeOutgoingMessage(rawDraft, snippets)
            : rawDraft.trim()

      const hasPayload = composedText.length > 0 || attachments.length > 0 || hasSendableRich
      if (!hasPayload) return 'noop'

      const isPlainTextOnly = composedText.length > 0 && attachments.length === 0 && !hasSendableRich
      const sessionRunning = Boolean(
        s.sessions.find((x) => x.session_id === sessionId)?.is_running ||
          s.snapshots[sessionId]?.summary.is_running,
      )
      const isBusy = Boolean(
        s.liveTurns[sessionId] ||
          s.isQueueDispatchInFlight(sessionId) ||
          activeSendLockBySession.has(sessionId) ||
          (s.queuedMessagesBySession[sessionId]?.length ?? 0) > 0 ||
          sessionRunning,
      )

      const enqueuePlainText = (preserveCurrentDraft: boolean) => {
        if (!preserveCurrentDraft) {
          const queued = get().enqueueComposerMessage(sessionId, composedText, mentions)
          if (queued && snippets.length > 0) {
            get().clearPastedSnippets?.(sessionId)
          }
          return Boolean(queued)
        }
        const trimmed = composedText.trim()
        if (!trimmed) return false
        const item: QueuedComposerMessage = {
          id: nextQueueId(),
          sessionId,
          text: trimmed,
          mentions: [...mentions],
          createdAtMs: Date.now(),
        }
        set((cur) => ({
          queuedMessagesBySession: {
            ...cur.queuedMessagesBySession,
            [sessionId]: [...(cur.queuedMessagesBySession[sessionId] ?? []), item],
          },
        }) as Partial<T>)
        return true
      }

      if (isBusy && isPlainTextOnly) {
        return enqueuePlainText(explicitText !== undefined) ? 'queued' : 'noop'
      }

      const snapshot: ComposerSendSnapshot = {
        rawDraft,
        snippets,
        attachments,
        richAttachments,
        composedText,
      }
      const client = s.client
      activeSendLockBySession.add(sessionId)
      draftHandlers.beginPendingUserSend(sessionId)
      try {
        const ok = await get().sendMessage(sessionId, explicitText, mentions, { snapshot })
        if (ok) return 'sent'
        // If daemon rejected with busy `conflict` at a turn boundary, automatically fall back to FIFO enqueue (0 loss).
        if (get().client === client && isPlainTextOnly) {
          const curErr = (
            get() as unknown as {
              sessionErrors?: Record<string, { error?: { code?: string | null } } | null | undefined>
            }
          ).sessionErrors?.[sessionId]
          if (curErr?.error?.code === 'conflict') {
            const curDraft = get().draftsBySession[sessionId] ?? ''
            const userTypedMore = explicitText !== undefined || (curDraft.length > 0 && curDraft !== rawDraft)
            if (enqueuePlainText(userTypedMore)) {
              if (!userTypedMore && snippets.length > 0) {
                get().clearPastedSnippets?.(sessionId)
              }
              set((cur) => {
                const errs = (
                  cur as unknown as {
                    sessionErrors?: Record<string, unknown>
                  }
                ).sessionErrors
                if (!errs || !(sessionId in errs)) return {} as Partial<T>
                return { sessionErrors: { ...errs, [sessionId]: null } } as unknown as Partial<T>
              })
              return 'queued'
            }
          }
        }
        return 'noop'
      } finally {
        activeSendLockBySession.delete(sessionId)
        draftHandlers.endPendingUserSend(sessionId)
      }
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
      const currentAttachments = state.attachmentsBySession[sessionId] ?? []
      const currentRichAttachments = state.richAttachmentsBySession?.[sessionId] ?? []
      const currentPasted = state.pastedSnippetsBySession[sessionId] ?? []
      const hasCurrentContent =
        currentDraft.trim().length > 0 ||
        currentAttachments.length > 0 ||
        currentRichAttachments.length > 0 ||
        currentPasted.length > 0

      const stashedText = state.stashedDraftBySession[sessionId] ?? null
      const stashedAtts = state.stashedAttachmentsBySession[sessionId] ?? null
      const stashedRich = state.stashedRichAttachmentsBySession[sessionId] ?? null
      const stashedPasted = state.stashedPastedSnippetsBySession[sessionId] ?? null
      const hasStashedContent =
        Boolean(stashedText && stashedText.trim().length > 0) ||
        Boolean(stashedAtts && stashedAtts.length > 0) ||
        Boolean(stashedRich && stashedRich.length > 0) ||
        Boolean(stashedPasted && stashedPasted.length > 0)

      if (hasCurrentContent) {
        set((s) => ({
          stashedDraftBySession: {
            ...s.stashedDraftBySession,
            [sessionId]: currentDraft.trim().length > 0 ? currentDraft : null,
          },
          stashedAttachmentsBySession: {
            ...s.stashedAttachmentsBySession,
            [sessionId]: currentAttachments.length > 0 ? [...currentAttachments] : null,
          },
          stashedRichAttachmentsBySession: {
            ...s.stashedRichAttachmentsBySession,
            [sessionId]: currentRichAttachments.length > 0 ? [...currentRichAttachments] : null,
          },
          stashedPastedSnippetsBySession: {
            ...s.stashedPastedSnippetsBySession,
            [sessionId]: currentPasted.length > 0 ? [...currentPasted] : null,
          },
          draftsBySession: { ...s.draftsBySession, [sessionId]: stashedText ?? '' },
          attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: stashedAtts ? [...stashedAtts] : [] },
          richAttachmentsBySession: {
            ...(s.richAttachmentsBySession ?? {}),
            [sessionId]: stashedRich ? [...stashedRich] : [],
          },
          pastedSnippetsBySession: {
            ...s.pastedSnippetsBySession,
            [sessionId]: stashedPasted ? [...stashedPasted] : [],
          },
        }) as Partial<T>)
        draftHandlers.onSessionDraftMutated(sessionId, 'stash')
        return 'stashed'
      }

      if (hasStashedContent) {
        set((s) => ({
          stashedDraftBySession: { ...s.stashedDraftBySession, [sessionId]: null },
          stashedAttachmentsBySession: { ...s.stashedAttachmentsBySession, [sessionId]: null },
          stashedRichAttachmentsBySession: { ...s.stashedRichAttachmentsBySession, [sessionId]: null },
          stashedPastedSnippetsBySession: { ...s.stashedPastedSnippetsBySession, [sessionId]: null },
          draftsBySession: { ...s.draftsBySession, [sessionId]: stashedText ?? '' },
          attachmentsBySession: { ...s.attachmentsBySession, [sessionId]: stashedAtts ? [...stashedAtts] : [] },
          richAttachmentsBySession: {
            ...(s.richAttachmentsBySession ?? {}),
            [sessionId]: stashedRich ? [...stashedRich] : [],
          },
          pastedSnippetsBySession: {
            ...s.pastedSnippetsBySession,
            [sessionId]: stashedPasted ? [...stashedPasted] : [],
          },
        }) as Partial<T>)
        draftHandlers.onSessionDraftMutated(sessionId, 'stash')
        return 'restored'
      }

      return 'noop'
    },
  }
}
