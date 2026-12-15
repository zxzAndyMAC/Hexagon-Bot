// D42-1 Daily Usability Slice: Per-session queued messages while streaming, auto-relay on completion,
// Edit / Delete / Interrupt & Steer, automatic localStorage unsent draft persistence,
// ArrowUp/ArrowDown prompt history, and 1-click Stash / Restore Draft.
import type { BotId, SessionId } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { readW3Storage, writeW3Storage } from './storage'
import type { ComposerQueueSlice, QueuedComposerMessage, W3Slice, W3SliceHost } from './w3Types'

const MAX_PROMPT_HISTORY_PER_SESSION = 50
const PERSISTED_DRAFTS_KEY = 'persistedSessionDrafts'
const PROMPT_HISTORY_KEY = 'promptHistoryBySession'
const STASHED_DRAFTS_KEY = 'stashedDraftBySession'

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
  const nextQueueId = () => {
    qSeq += 1
    return `qmsg_${Date.now()}_${qSeq}`
  }

  return {
    queuedMessagesBySession: {},
    promptHistoryBySession: readW3Storage<Record<SessionId, string[]>>(PROMPT_HISTORY_KEY, {}),
    promptHistoryCursorBySession: {},
    stashedDraftBySession: readW3Storage<Record<SessionId, string | null>>(STASHED_DRAFTS_KEY, {}),

    isQueueDispatchInFlight: (sessionId: SessionId) => inFlightQueueDispatch.has(sessionId),

    clearQueueDispatchGuards: () => {
      inFlightQueueDispatch.clear()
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
      if (inFlightQueueDispatch.has(sessionId)) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      if (list.length === 0) return false
      const [head, ...rest] = list
      inFlightQueueDispatch.add(sessionId)
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: rest,
        },
      }) as Partial<T>)
      try {
        const ok = await get().sendMessage(sessionId, head.text, head.mentions, { isolateComposer: true })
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

    interruptAndSteerQueued: async (sessionId: SessionId, id: string) => {
      if (inFlightQueueDispatch.has(sessionId)) return false
      const list = get().queuedMessagesBySession[sessionId] ?? []
      const target = list.find((m) => m.id === id)
      if (!target) return false
      inFlightQueueDispatch.add(sessionId)
      // Remove chosen item from queue first so turn completion won't double-send it.
      set((s) => ({
        queuedMessagesBySession: {
          ...s.queuedMessagesBySession,
          [sessionId]: (s.queuedMessagesBySession[sessionId] ?? []).filter((m) => m.id !== id),
        },
      }) as Partial<T>)
      try {
        await get().cancelActiveTurn(sessionId)
        const ok = await get().sendMessage(sessionId, target.text, target.mentions, { isolateComposer: true })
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
      }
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
