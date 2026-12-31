// Wave P1-B Store Slice: In-turn Multi-Question AskWizard (`ask_question`) & Child Task QuestionBubbles.
// Invariants:
// - Frozen EMPTY_* selector singletons (never allocate fresh arrays/objects from selectors).
// - Lossless per-(wizard_id, question_id) draft map preserved across steps, renders, stream updates & expiry.
// - Monotonic `bubble_epoch` enforcement: newer epoch or revocation/resolution immediately evicts stale bubbles
//   and rejects replies targeting an outdated epoch.
// - Per-entity busy locks cleared in `finally` + stale-client & monotonic request guards.
import type {
  AskWizardDraftAnswer,
  AskWizardView,
  GroupTaskId,
  ProtocolError,
  QuestionBubbleView,
  SafeU64,
  SessionId,
  StreamDeltaEvent,
  UuidV7,
  WizardContextRef,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, type HexClient } from '@/transport/client'

export const EMPTY_ASK_WIZARD_IDS: readonly UuidV7[] = Object.freeze([])
export const EMPTY_QUESTION_BUBBLE_IDS: readonly UuidV7[] = Object.freeze([])
export const EMPTY_WIZARD_DRAFT_ANSWER: Readonly<AskWizardDraftAnswer> = Object.freeze({
  question_id: '',
  selected_option_ids: Object.freeze([]) as unknown as string[],
  custom_text: null,
})

export function wizardDraftKey(wizardId: UuidV7, questionId: string): string {
  return `${wizardId}::${questionId}`
}

export function bubbleTaskKey(parentSessionId: SessionId, childTaskId: GroupTaskId): string {
  return `${parentSessionId}::${childTaskId}`
}

function isTerminalWizardState(state: AskWizardView['state'] | undefined): boolean {
  return state === 'submitted' || state === 'cancelled' || state === 'expired_to_needs_you'
}

export type AskCollabStreamDelta = Extract<
  StreamDeltaEvent,
  {
    kind:
      | 'question_wizard_opened'
      | 'question_wizard_updated'
      | 'question_bubble_opened'
      | 'question_bubble_resolved'
  }
>

export interface AskCollabSlice {
  askWizardsById: Record<UuidV7, AskWizardView>
  askWizardIdsBySession: Record<SessionId, UuidV7[]>
  askWizardDraftsByKey: Record<string, AskWizardDraftAnswer>
  askWizardStepById: Record<UuidV7, number>
  askWizardBusyById: Record<UuidV7, boolean>
  askWizardErrorById: Record<UuidV7, ProtocolError | null>

  questionBubblesById: Record<UuidV7, QuestionBubbleView>
  questionBubbleIdsBySession: Record<SessionId, UuidV7[]>
  questionBubbleMaxEpochByTask: Record<string, SafeU64>
  questionBubbleBusyById: Record<UuidV7, boolean>
  questionBubbleErrorById: Record<UuidV7, ProtocolError | null>

  refreshAskWizards: (sessionId: SessionId, includeTerminal?: boolean) => Promise<AskWizardView[]>
  refreshAllAskWizards: (sessionIds: readonly SessionId[], includeTerminal?: boolean) => Promise<AskWizardView[]>
  pruneTerminalAskWizards: (keepSessionId?: SessionId | null) => void
  setAskWizardStep: (wizardId: UuidV7, stepIndex: number) => void
  updateAskWizardDraft: (wizardId: UuidV7, answer: AskWizardDraftAnswer) => void
  saveAskWizardDraft: (wizardId: UuidV7) => Promise<AskWizardView | null>
  submitAskWizard: (wizardId: UuidV7) => Promise<AskWizardView | null>
  cancelAskWizard: (wizardId: UuidV7) => Promise<AskWizardView | null>

  refreshQuestionBubbles: (
    parentSessionId: SessionId,
    includeResolved?: boolean,
  ) => Promise<QuestionBubbleView[]>
  answerQuestionBubble: (
    bubbleId: UuidV7,
    bubbleEpoch: SafeU64,
    answerText: string,
    evidenceRefs?: WizardContextRef[],
  ) => Promise<QuestionBubbleView | null>
  dismissQuestionBubble: (bubbleId: UuidV7, bubbleEpoch: SafeU64) => Promise<boolean>

  applyAskCollabStreamDelta: (delta: AskCollabStreamDelta) => void
  resetAskCollabState: () => void
}

export interface AskCollabSliceHost extends AskCollabSlice {
  client: HexClient
  pushToast: (t: { tone: 'info' | 'ok' | 'err'; text: string; code?: string }) => number
  refreshNeedsYou?: (workspaceScopeId?: string | null) => Promise<void>
  refreshSessionSnapshot?: (sessionId: SessionId) => Promise<unknown>
}

function seedMissingDrafts(
  existingDrafts: Record<string, AskWizardDraftAnswer>,
  wizard: AskWizardView,
): Record<string, AskWizardDraftAnswer> {
  const incoming = wizard.draft_answers ?? []
  if (incoming.length === 0) return existingDrafts
  let mutated = false
  const next = { ...existingDrafts }
  for (const ans of incoming) {
    const key = wizardDraftKey(wizard.wizard_id, ans.question_id)
    if (!next[key]) {
      next[key] = {
        question_id: ans.question_id,
        selected_option_ids: [...(ans.selected_option_ids ?? [])],
        custom_text: ans.custom_text ?? null,
      }
      mutated = true
    }
  }
  return mutated ? next : existingDrafts
}

function collectWizardDraftAnswers(
  wizard: AskWizardView,
  draftsByKey: Record<string, AskWizardDraftAnswer>,
): AskWizardDraftAnswer[] {
  return wizard.questions.map((q) => {
    const local = draftsByKey[wizardDraftKey(wizard.wizard_id, q.question_id)]
    if (local) {
      return {
        question_id: q.question_id,
        selected_option_ids: [...(local.selected_option_ids ?? [])],
        custom_text: local.custom_text ?? null,
      }
    }
    const serverAns = (wizard.draft_answers ?? []).find((a) => a.question_id === q.question_id)
    return {
      question_id: q.question_id,
      selected_option_ids: [...(serverAns?.selected_option_ids ?? [])],
      custom_text: serverAns?.custom_text ?? null,
    }
  })
}

export function createAskCollabSlice<T extends AskCollabSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): AskCollabSlice {
  const reqSeq = new Map<string, number>()
  const wizardBusy = new Set<UuidV7>()
  const bubbleBusy = new Set<UuidV7>()

  const bump = (key: string): number => {
    const next = (reqSeq.get(key) ?? 0) + 1
    reqSeq.set(key, next)
    return next
  }

  const isFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && reqSeq.get(key) === seq

  const setWizardBusy = (wizardId: UuidV7, busy: boolean) => {
    if (busy) wizardBusy.add(wizardId)
    else wizardBusy.delete(wizardId)
    set((s) => {
      const next = { ...s.askWizardBusyById }
      if (busy) next[wizardId] = true
      else delete next[wizardId]
      return { askWizardBusyById: next } as Partial<T>
    })
  }

  const setBubbleBusy = (bubbleId: UuidV7, busy: boolean) => {
    if (busy) bubbleBusy.add(bubbleId)
    else bubbleBusy.delete(bubbleId)
    set((s) => {
      const next = { ...s.questionBubbleBusyById }
      if (busy) next[bubbleId] = true
      else delete next[bubbleId]
      return { questionBubbleBusyById: next } as Partial<T>
    })
  }

  const evictBubblesForTask = (
    state: T,
    parentSessionId: SessionId,
    childTaskId: GroupTaskId,
    maxEpoch: SafeU64,
    includeEqualEpoch: boolean,
  ): Pick<T, 'questionBubblesById' | 'questionBubbleIdsBySession' | 'questionBubbleMaxEpochByTask'> => {
    const tKey = bubbleTaskKey(parentSessionId, childTaskId)
    const nextMaxEpoch = Math.max(state.questionBubbleMaxEpochByTask[tKey] ?? 0, maxEpoch)
    const nextById = { ...state.questionBubblesById }
    const evictedIds = new Set<UuidV7>()
    for (const [id, b] of Object.entries(nextById)) {
      if (b.parent_session_id === parentSessionId && b.child_task_id === childTaskId) {
        const stale = includeEqualEpoch ? b.bubble_epoch <= nextMaxEpoch : b.bubble_epoch < nextMaxEpoch
        if (stale) {
          delete nextById[id]
          evictedIds.add(id)
        }
      }
    }
    const prevIds = state.questionBubbleIdsBySession[parentSessionId] ?? []
    const nextIds =
      evictedIds.size > 0 ? prevIds.filter((id) => !evictedIds.has(id)) : prevIds
    return {
      questionBubblesById: nextById,
      questionBubbleIdsBySession:
        evictedIds.size > 0
          ? { ...state.questionBubbleIdsBySession, [parentSessionId]: nextIds }
          : state.questionBubbleIdsBySession,
      questionBubbleMaxEpochByTask: {
        ...state.questionBubbleMaxEpochByTask,
        [tKey]: nextMaxEpoch,
      },
    }
  }

  return {
    askWizardsById: {},
    askWizardIdsBySession: {},
    askWizardDraftsByKey: {},
    askWizardStepById: {},
    askWizardBusyById: {},
    askWizardErrorById: {},

    questionBubblesById: {},
    questionBubbleIdsBySession: {},
    questionBubbleMaxEpochByTask: {},
    questionBubbleBusyById: {},
    questionBubbleErrorById: {},

    refreshAskWizards: async (sessionId, includeTerminal = false) => {
      const client = get().client
      const key = `wiz:list:${sessionId}`
      const seq = bump(key)
      try {
        const res = await client.query({
          op: 'list_ask_wizards',
          session_id: sessionId,
          include_terminal: includeTerminal,
        })
        if (!isFresh(key, seq, client)) return []
        if (res.op === 'ask_wizard_list') {
          set((s) => {
            const nextById = { ...s.askWizardsById }
            let nextDrafts = s.askWizardDraftsByKey
            const ids: UuidV7[] = []
            for (const w of res.wizards) {
              nextById[w.wizard_id] = w
              nextDrafts = seedMissingDrafts(nextDrafts, w)
              ids.push(w.wizard_id)
            }
            return {
              askWizardsById: nextById,
              askWizardIdsBySession: { ...s.askWizardIdsBySession, [sessionId]: ids },
              askWizardDraftsByKey: nextDrafts,
            } as Partial<T>
          })
          return res.wizards
        }
        return []
      } catch {
        return []
      }
    },

    refreshAllAskWizards: async (sessionIds, includeTerminal = true) => {
      const uniqueIds = [...new Set(sessionIds.filter((id): id is SessionId => Boolean(id && id.trim())))]
      if (uniqueIds.length === 0) return []
      const settled = await Promise.allSettled(
        uniqueIds.map((sid) => get().refreshAskWizards(sid, includeTerminal)),
      )
      const merged: AskWizardView[] = []
      const seen = new Set<UuidV7>()
      for (const item of settled) {
        if (item.status !== 'fulfilled') continue
        for (const w of item.value) {
          if (seen.has(w.wizard_id)) continue
          seen.add(w.wizard_id)
          merged.push(w)
        }
      }
      return merged
    },

    pruneTerminalAskWizards: (keepSessionId = null) => {
      set((s) => {
        const dropIds = new Set<UuidV7>()
        for (const [id, w] of Object.entries(s.askWizardsById)) {
          const st = w.state ?? 'pending'
          if ((st === 'submitted' || st === 'cancelled') && (!keepSessionId || w.session_id !== keepSessionId)) {
            dropIds.add(id)
          }
        }
        if (dropIds.size === 0) return s
        const nextById = { ...s.askWizardsById }
        const nextSteps = { ...s.askWizardStepById }
        const nextErrors = { ...s.askWizardErrorById }
        for (const id of dropIds) {
          delete nextById[id]
          delete nextSteps[id]
          delete nextErrors[id]
        }
        const nextDrafts: Record<string, AskWizardDraftAnswer> = {}
        for (const [k, v] of Object.entries(s.askWizardDraftsByKey)) {
          const sep = k.indexOf('::')
          const wid = sep > 0 ? k.slice(0, sep) : ''
          if (!dropIds.has(wid)) nextDrafts[k] = v
        }
        const nextIdsBySession: Record<SessionId, UuidV7[]> = {}
        for (const [sid, ids] of Object.entries(s.askWizardIdsBySession)) {
          const kept = ids.filter((id) => !dropIds.has(id))
          if (kept.length > 0) nextIdsBySession[sid] = kept
        }
        return {
          askWizardsById: nextById,
          askWizardIdsBySession: nextIdsBySession,
          askWizardDraftsByKey: nextDrafts,
          askWizardStepById: nextSteps,
          askWizardErrorById: nextErrors,
        } as Partial<T>
      })
    },

    setAskWizardStep: (wizardId, stepIndex) => {
      const wizard = get().askWizardsById[wizardId]
      const maxIdx = Math.max(0, (wizard?.questions.length ?? 1) - 1)
      const clamped = Math.min(Math.max(0, stepIndex), maxIdx)
      set((s) => ({
        askWizardStepById: { ...s.askWizardStepById, [wizardId]: clamped },
      }) as Partial<T>)
    },

    updateAskWizardDraft: (wizardId, answer) => {
      const key = wizardDraftKey(wizardId, answer.question_id)
      set((s) => {
        const existing = s.askWizardsById[wizardId]
        const nextWizard =
          existing && (existing.state ?? 'pending') === 'pending'
            ? { ...existing, state: 'drafted' as const }
            : existing
        return {
          askWizardDraftsByKey: {
            ...s.askWizardDraftsByKey,
            [key]: {
              question_id: answer.question_id,
              selected_option_ids: [...(answer.selected_option_ids ?? [])],
              custom_text: answer.custom_text ?? null,
            },
          },
          askWizardsById: nextWizard
            ? { ...s.askWizardsById, [wizardId]: nextWizard }
            : s.askWizardsById,
        } as Partial<T>
      })
    },

    saveAskWizardDraft: async (wizardId) => {
      const wizard = get().askWizardsById[wizardId]
      if (!wizard) return null
      if (isTerminalWizardState(wizard.state ?? 'pending')) {
        return wizard
      }
      const client = get().client
      const key = `wiz:save:${wizardId}`
      const seq = bump(key)
      const answers = collectWizardDraftAnswers(wizard, get().askWizardDraftsByKey)
      try {
        const res = await client.command({
          op: 'save_ask_wizard_draft',
          wizard_id: wizardId,
          answers,
        })
        if (!isFresh(key, seq, client) || isTerminalWizardState(get().askWizardsById[wizardId]?.state)) {
          return null
        }
        if (res.op === 'ask_wizard_updated') {
          set((s) => {
            if (isTerminalWizardState(s.askWizardsById[wizardId]?.state)) return s
            return {
              askWizardsById: { ...s.askWizardsById, [wizardId]: res.wizard },
              askWizardDraftsByKey: seedMissingDrafts(s.askWizardDraftsByKey, res.wizard),
              askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: null },
            } as Partial<T>
          })
          return res.wizard
        }
        return null
      } catch (err) {
        if (isFresh(key, seq, client) && !isTerminalWizardState(get().askWizardsById[wizardId]?.state)) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: pe },
          }) as Partial<T>)
        }
        return null
      }
    },

    submitAskWizard: async (wizardId) => {
      if (wizardBusy.has(wizardId)) return null
      const wizard = get().askWizardsById[wizardId]
      if (!wizard) return null
      const curState = wizard.state ?? 'pending'
      if (curState === 'submitted' || curState === 'cancelled') return wizard
      bump(`wiz:save:${wizardId}`)
      const client = get().client
      const answers = collectWizardDraftAnswers(wizard, get().askWizardDraftsByKey)
      setWizardBusy(wizardId, true)
      try {
        const res = await client.command({
          op: 'submit_ask_wizard',
          wizard_id: wizardId,
          answers,
        })
        if (get().client !== client) return null
        if (res.op === 'ask_wizard_updated') {
          set((s) => ({
            askWizardsById: { ...s.askWizardsById, [wizardId]: res.wizard },
            askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: null },
          }) as Partial<T>)
          const targetSid = res.wizard.session_id || wizard.session_id
          void get().refreshNeedsYou?.(null)
          if (targetSid) void get().refreshSessionSnapshot?.(targetSid)
          return res.wizard
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: pe },
          }) as Partial<T>)
          if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        if (get().client === client) setWizardBusy(wizardId, false)
        else wizardBusy.delete(wizardId)
      }
    },

    cancelAskWizard: async (wizardId) => {
      if (wizardBusy.has(wizardId)) return null
      bump(`wiz:save:${wizardId}`)
      const client = get().client
      setWizardBusy(wizardId, true)
      try {
        const res = await client.command({ op: 'cancel_ask_wizard', wizard_id: wizardId })
        if (get().client !== client) return null
        if (res.op === 'ask_wizard_updated') {
          const fallbackSid = get().askWizardsById[wizardId]?.session_id
          set((s) => ({
            askWizardsById: { ...s.askWizardsById, [wizardId]: res.wizard },
            askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: null },
          }) as Partial<T>)
          const targetSid = res.wizard.session_id || fallbackSid
          void get().refreshNeedsYou?.(null)
          if (targetSid) void get().refreshSessionSnapshot?.(targetSid)
          return res.wizard
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            askWizardErrorById: { ...s.askWizardErrorById, [wizardId]: pe },
          }) as Partial<T>)
          if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        if (get().client === client) setWizardBusy(wizardId, false)
        else wizardBusy.delete(wizardId)
      }
    },

    refreshQuestionBubbles: async (parentSessionId, includeResolved = false) => {
      const client = get().client
      const key = `bubble:list:${parentSessionId}`
      const seq = bump(key)
      try {
        const res = await client.query({
          op: 'list_question_bubbles',
          parent_session_id: parentSessionId,
          include_resolved: includeResolved,
        })
        if (!isFresh(key, seq, client)) return []
        if (res.op === 'question_bubble_list') {
          set((s) => {
            const nextById = { ...s.questionBubblesById }
            const nextMaxEpoch = { ...s.questionBubbleMaxEpochByTask }
            const ids: UuidV7[] = []
            for (const b of res.bubbles) {
              const tKey = bubbleTaskKey(b.parent_session_id, b.child_task_id)
              const knownMax = nextMaxEpoch[tKey] ?? 0
              if (b.bubble_epoch < knownMax) continue
              nextMaxEpoch[tKey] = Math.max(knownMax, b.bubble_epoch)
              if (!includeResolved && (b.state ?? 'pending') !== 'pending') continue
              nextById[b.bubble_id] = b
              ids.push(b.bubble_id)
            }
            return {
              questionBubblesById: nextById,
              questionBubbleIdsBySession: { ...s.questionBubbleIdsBySession, [parentSessionId]: ids },
              questionBubbleMaxEpochByTask: nextMaxEpoch,
            } as Partial<T>
          })
          return res.bubbles
        }
        return []
      } catch {
        return []
      }
    },

    answerQuestionBubble: async (bubbleId, bubbleEpoch, answerText, evidenceRefs = []) => {
      if (bubbleBusy.has(bubbleId)) return null
      const trimmed = answerText.trim()
      if (!trimmed) return null
      const current = get().questionBubblesById[bubbleId]
      if (!current) {
        const staleErr: ProtocolError = {
          code: 'conflict',
          message: i18n.t('questionBubble.staleEpochRejected'),
          retryable: false,
          recovery_action: { kind: 'none' },
        }
        set((s) => ({
          questionBubbleErrorById: { ...s.questionBubbleErrorById, [bubbleId]: staleErr },
        }) as Partial<T>)
        return null
      }
      const tKey = bubbleTaskKey(current.parent_session_id, current.child_task_id)
      const knownMax = get().questionBubbleMaxEpochByTask[tKey] ?? current.bubble_epoch
      if (bubbleEpoch !== current.bubble_epoch || bubbleEpoch < knownMax) {
        const staleErr: ProtocolError = {
          code: 'conflict',
          message: i18n.t('questionBubble.staleEpochRejected'),
          retryable: false,
          recovery_action: { kind: 'none' },
        }
        set((s) => ({
          questionBubbleErrorById: { ...s.questionBubbleErrorById, [bubbleId]: staleErr },
        }) as Partial<T>)
        get().pushToast({ tone: 'err', text: staleErr.message, code: 'conflict' })
        return null
      }

      const client = get().client
      setBubbleBusy(bubbleId, true)
      try {
        const res = await client.command({
          op: 'answer_question_bubble',
          bubble_id: bubbleId,
          bubble_epoch: bubbleEpoch,
          answer_text: trimmed,
          evidence_refs: evidenceRefs,
        })
        if (get().client !== client) return null
        if (res.op === 'question_bubble_updated') {
          const updated = res.bubble
          set((s) => {
            const evicted = evictBubblesForTask(
              s,
              updated.parent_session_id,
              updated.child_task_id,
              updated.bubble_epoch,
              true,
            )
            return {
              ...evicted,
              questionBubbleErrorById: { ...s.questionBubbleErrorById, [bubbleId]: null },
            } as Partial<T>
          })
          return updated
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            questionBubbleErrorById: { ...s.questionBubbleErrorById, [bubbleId]: pe },
          }) as Partial<T>)
          if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return null
      } finally {
        if (get().client === client) setBubbleBusy(bubbleId, false)
        else bubbleBusy.delete(bubbleId)
      }
    },

    dismissQuestionBubble: async (bubbleId, bubbleEpoch) => {
      if (bubbleBusy.has(bubbleId)) return false
      const current = get().questionBubblesById[bubbleId]
      if (!current) return false
      const tKey = bubbleTaskKey(current.parent_session_id, current.child_task_id)
      const knownMax = get().questionBubbleMaxEpochByTask[tKey] ?? current.bubble_epoch
      if (bubbleEpoch !== current.bubble_epoch || bubbleEpoch < knownMax) {
        return false
      }
      const client = get().client
      setBubbleBusy(bubbleId, true)
      try {
        const res = await client.command({
          op: 'dismiss_question_bubble',
          bubble_id: bubbleId,
          bubble_epoch: bubbleEpoch,
        })
        if (get().client !== client) return false
        if (res.op === 'question_bubble_updated') {
          set((s) =>
            evictBubblesForTask(
              s,
              res.bubble.parent_session_id,
              res.bubble.child_task_id,
              res.bubble.bubble_epoch,
              true,
            ) as Partial<T>,
          )
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set((s) => ({
            questionBubbleErrorById: { ...s.questionBubbleErrorById, [bubbleId]: pe },
          }) as Partial<T>)
          if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        }
        return false
      } finally {
        if (get().client === client) setBubbleBusy(bubbleId, false)
        else bubbleBusy.delete(bubbleId)
      }
    },

    applyAskCollabStreamDelta: (delta) => {
      switch (delta.kind) {
        case 'question_wizard_opened': {
          const w = delta.wizard
          set((s) => {
            const prevIds = s.askWizardIdsBySession[delta.session_id] ?? []
            const nextIds = prevIds.includes(w.wizard_id) ? prevIds : [w.wizard_id, ...prevIds]
            return {
              askWizardsById: { ...s.askWizardsById, [w.wizard_id]: w },
              askWizardIdsBySession: { ...s.askWizardIdsBySession, [delta.session_id]: nextIds },
              askWizardDraftsByKey: seedMissingDrafts(s.askWizardDraftsByKey, w),
            } as Partial<T>
          })
          break
        }

        case 'question_wizard_updated': {
          if (isTerminalWizardState(delta.state)) {
            bump(`wiz:save:${delta.wizard_id}`)
          }
          set((s) => {
            const existing = s.askWizardsById[delta.wizard_id]
            if (!existing) return s
            // Preserve all local drafts intact (including on `expired_to_needs_you`!).
            return {
              askWizardsById: {
                ...s.askWizardsById,
                [delta.wizard_id]: {
                  ...existing,
                  state: delta.state,
                  needs_you_item_id:
                    delta.needs_you_item_id !== undefined
                      ? delta.needs_you_item_id
                      : existing.needs_you_item_id,
                },
              },
            } as Partial<T>
          })
          break
        }

        case 'question_bubble_opened': {
          const b = delta.bubble
          set((s) => {
            const tKey = bubbleTaskKey(b.parent_session_id, b.child_task_id)
            const knownMax = s.questionBubbleMaxEpochByTask[tKey] ?? 0
            // Ignore stale epoch arrivals strictly older than our monotonic watermark.
            if (b.bubble_epoch < knownMax) return s
            const evicted = evictBubblesForTask(
              s,
              b.parent_session_id,
              b.child_task_id,
              b.bubble_epoch,
              false,
            )
            const nextById = { ...evicted.questionBubblesById, [b.bubble_id]: b }
            const baseIds = evicted.questionBubbleIdsBySession[b.parent_session_id] ?? []
            const nextIds = baseIds.includes(b.bubble_id) ? baseIds : [b.bubble_id, ...baseIds]
            return {
              questionBubblesById: nextById,
              questionBubbleIdsBySession: {
                ...evicted.questionBubbleIdsBySession,
                [b.parent_session_id]: nextIds,
              },
              questionBubbleMaxEpochByTask: evicted.questionBubbleMaxEpochByTask,
            } as Partial<T>
          })
          break
        }

        case 'question_bubble_resolved': {
          set((s) =>
            evictBubblesForTask(
              s,
              delta.session_id,
              delta.child_task_id,
              delta.bubble_epoch,
              true,
            ) as Partial<T>,
          )
          break
        }
      }
    },

    resetAskCollabState: () => {
      reqSeq.clear()
      wizardBusy.clear()
      bubbleBusy.clear()
      set({
        askWizardsById: {},
        askWizardIdsBySession: {},
        askWizardDraftsByKey: {},
        askWizardStepById: {},
        askWizardBusyById: {},
        askWizardErrorById: {},
        questionBubblesById: {},
        questionBubbleIdsBySession: {},
        questionBubbleMaxEpochByTask: {},
        questionBubbleBusyById: {},
        questionBubbleErrorById: {},
      } as Partial<T>)
    },
  }
}
