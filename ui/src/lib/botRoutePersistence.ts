// D47-4 Copy-on-Write Bot Route & Fallback Chain Persistence.
// Isolates shared FallbackChains by forking a dedicated chain before rebinding the target Bot,
// enforces (backend_id, model_id) uniqueness + daemon wire-safe effort sanitization,
// verifies authoritative wire acks & client identity, prunes invalidated session route caches,
// and ONLY writes local `botReasoningPrefs` after persistence succeeds.
import type { BackendId, Bot, FallbackChain, FallbackSlot, ResolvedModelSelection } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { clearBotReasoningPref, setBotReasoningPref, type StoredRouteReasoningPref } from '@/lib/botReasoningPrefs'
import { dedupeFallbackSlots, sanitizeSlotsForWire } from '@/lib/fallbackSlotHelpers'
import { normalizeProtocolError, type HexClient } from '@/transport'

export interface BotPrimaryRouteInput {
  backendId: BackendId
  modelId: string
  effort: string | null
}

export interface SaveBotFallbackSlotsOptions {
  /** Explicit UI effort to record in `botReasoningPrefs` for slot 0 after wire persistence succeeds. */
  primaryUiEffort?: string | null
  /** Whether to update `botReasoningPrefs` from slot 0 even when `primaryUiEffort` is omitted. */
  syncPrimaryPref?: boolean
}

function pruneSessionRouteCaches(botId: string, nextChain: FallbackChain) {
  const s = useAppStore.getState()
  const activeSlots = nextChain.slots.filter((sl) => sl.health.kind !== 'disabled')
  const ok = (b: string, m: string) => activeSlots.some((sl) => sl.backend_id === b && sl.model_id === m)
  const nextOv = { ...s.overrideBackendBySession }
  const nextSel = { ...s.activeModelSelectionBySession }
  let ovChanged = false
  let selChanged = false
  for (const sess of s.sessions) {
    const sel = nextSel[sess.session_id]
    if (sel && sel.bot_id === botId && !ok(sel.next_turn_backend_id, sel.next_turn_model_id)) {
      delete nextSel[sess.session_id]
      selChanged = true
    }
    if (sess.target.kind === 'direct_bot' && sess.target.bot_id === botId) {
      const ov = nextOv[sess.session_id]
      if (ov && !ok(ov.backend_id, ov.model_id)) {
        delete nextOv[sess.session_id]
        ovChanged = true
      }
    }
  }
  return {
    ...(ovChanged ? { overrideBackendBySession: nextOv } : {}),
    ...(selChanged ? { activeModelSelectionBySession: nextSel } : {}),
  }
}

export async function saveBotFallbackSlots(
  bot: Bot,
  rawNextSlots: readonly FallbackSlot[],
  opts?: SaveBotFallbackSlotsOptions,
): Promise<boolean> {
  const state = useAppStore.getState()
  const client = state.client
  // Strictly resolve by bot.fallback_chain_id — NEVER fall back to fallbackChains[0].
  const chain = state.fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)
  const sharedByOthers = Boolean(chain && state.bots.filter((b) => b.fallback_chain_id === chain.chain_id).length > 1)
  const isSharedOrMissing = !chain || chain.shared || sharedByOthers

  const dedupedUi = dedupeFallbackSlots(rawNextSlots)
  const wireSlots = sanitizeSlotsForWire(client.mode, state.backends, dedupedUi)
  if (wireSlots.length === 0 || dedupedUi.length === 0) return false

  const slot0Ui = dedupedUi[0]
  const prevSlot0 = chain?.slots[0]
  const slot0RouteChanged =
    !prevSlot0 || prevSlot0.backend_id !== slot0Ui.backend_id || prevSlot0.model_id !== slot0Ui.model_id
  const shouldSyncPref =
    opts?.primaryUiEffort !== undefined || Boolean(opts?.syncPrimaryPref) || slot0RouteChanged
  const nextPrefEffort = opts?.primaryUiEffort !== undefined ? opts.primaryUiEffort : (slot0Ui.effort ?? null)

  try {
    if (isSharedOrMissing) {
      const chainRes = await client.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: `${bot.display_name} Chain`,
        shared: false,
        slots: wireSlots,
      })
      if (useAppStore.getState().client !== client || chainRes.op !== 'fallback_chain_saved') return false
      const savedChain = chainRes.chain
      // Strictly valid protocol fields only — zero unknown JSON properties on `upsert_bot`.
      const botRes = await client.command({
        op: 'upsert_bot',
        bot_id: bot.bot_id,
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: savedChain.chain_id,
        tool_permissions: bot.tool_permissions,
      })
      if (useAppStore.getState().client !== client || botRes.op !== 'bot_saved') return false
      const pruned = pruneSessionRouteCaches(bot.bot_id, savedChain)
      useAppStore.setState((s) => ({
        fallbackChains: [...s.fallbackChains.filter((c) => c.chain_id !== savedChain.chain_id), savedChain],
        bots: s.bots.map((b) => (b.bot_id === bot.bot_id ? botRes.bot : b)),
        ...pruned,
      }))
      if (shouldSyncPref) {
        setBotReasoningPref(bot.bot_id, {
          backendId: slot0Ui.backend_id,
          modelId: slot0Ui.model_id,
          effort: nextPrefEffort,
        })
      }
      return true
    }

    const chainRes = await client.command({
      op: 'upsert_fallback_chain',
      chain_id: chain.chain_id,
      name: chain.name,
      shared: false,
      slots: wireSlots,
    })
    if (useAppStore.getState().client !== client || chainRes.op !== 'fallback_chain_saved') return false
    const savedChain = chainRes.chain
    const pruned = pruneSessionRouteCaches(bot.bot_id, savedChain)
    useAppStore.setState((s) => ({
      fallbackChains: s.fallbackChains.map((c) => (c.chain_id === savedChain.chain_id ? savedChain : c)),
      ...pruned,
    }))
    if (shouldSyncPref) {
      setBotReasoningPref(bot.bot_id, {
        backendId: slot0Ui.backend_id,
        modelId: slot0Ui.model_id,
        effort: nextPrefEffort,
      })
    }
    return true
  } catch (err) {
    if (useAppStore.getState().client === client) {
      const pe = normalizeProtocolError(err)
      if (pe.code !== 'user_cancelled') {
        useAppStore.getState().pushToast({ tone: 'err', text: pe.message, code: pe.code })
      }
    }
    return false
  }
}

export async function saveBotPrimaryRoute(bot: Bot, next: BotPrimaryRouteInput): Promise<boolean> {
  const state = useAppStore.getState()
  const chain = state.fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)
  const slot0: FallbackSlot = chain?.slots[0]
    ? { ...chain.slots[0], backend_id: next.backendId, model_id: next.modelId, effort: next.effort }
    : {
        backend_id: next.backendId,
        model_id: next.modelId,
        effort: next.effort,
        permission_profile: null,
        health: { kind: 'ready' },
      }
  const nextSlots: FallbackSlot[] = [slot0, ...(chain ? chain.slots.slice(1) : [])]
  return saveBotFallbackSlots(bot, nextSlots, { primaryUiEffort: next.effort })
}

export interface RollbackBotChainMutationParams {
  expectedClient: HexClient
  sessionId: string
  prevBot: Bot
  prevChain: FallbackChain | undefined
  prevBotPref: StoredRouteReasoningPref | null
  prevSelection: ResolvedModelSelection | null
  isCurrent?: () => boolean
}

export async function rollbackBotChainMutation({
  expectedClient,
  sessionId,
  prevBot,
  prevChain,
  prevBotPref,
  prevSelection,
  isCurrent,
}: RollbackBotChainMutationParams): Promise<boolean> {
  const stillCurrent = () =>
    isCurrent ? isCurrent() : useAppStore.getState().client === expectedClient
  if (!stillCurrent()) return false
  const afterBot = useAppStore.getState().bots.find((b) => b.bot_id === prevBot.bot_id)
  let rolledBack = false
  try {
    if (afterBot && afterBot.fallback_chain_id !== prevBot.fallback_chain_id) {
      const botRes = await expectedClient.command({
        op: 'upsert_bot',
        bot_id: prevBot.bot_id,
        display_name: prevBot.display_name,
        color_token: prevBot.color_token,
        soul_markdown: prevBot.soul.markdown,
        fallback_chain_id: prevBot.fallback_chain_id,
        tool_permissions: prevBot.tool_permissions,
      })
      if (!stillCurrent()) return false
      if (botRes.op === 'bot_saved') {
        useAppStore.setState((s) => ({
          bots: s.bots.map((b) => (b.bot_id === prevBot.bot_id ? botRes.bot : b)),
        }))
        rolledBack = true
      }
    } else if (prevChain) {
      const chainRes = await expectedClient.command({
        op: 'upsert_fallback_chain',
        chain_id: prevChain.chain_id,
        name: prevChain.name,
        shared: prevChain.shared,
        slots: prevChain.slots,
      })
      if (!stillCurrent()) return false
      if (chainRes.op === 'fallback_chain_saved') {
        useAppStore.setState((s) => ({
          fallbackChains: s.fallbackChains.map((c) =>
            c.chain_id === prevChain.chain_id ? chainRes.chain : c,
          ),
        }))
        rolledBack = true
      }
    }
  } catch {
    // Ignore wire rollback error; do NOT emit a duplicate error toast on top of selectTurnModel's failure toast.
    rolledBack = false
  }

  if (!stillCurrent()) return false
  if (rolledBack) {
    if (prevBotPref) {
      setBotReasoningPref(prevBot.bot_id, prevBotPref)
    } else {
      clearBotReasoningPref(prevBot.bot_id)
    }
    useAppStore.setState((s) => {
      const nextSel = { ...s.activeModelSelectionBySession }
      if (prevSelection === null) {
        delete nextSel[sessionId]
      } else {
        nextSel[sessionId] = prevSelection
      }
      return { activeModelSelectionBySession: nextSel }
    })
    return true
  }

  useAppStore.setState((s) => {
    if (!(sessionId in s.activeModelSelectionBySession)) return s
    const nextSel = { ...s.activeModelSelectionBySession }
    delete nextSel[sessionId]
    return { activeModelSelectionBySession: nextSel }
  })
  return false
}
