// D47-4 Local persistence helper for Bot & Group reasoning preferences (<= 150L).
// Strictly enforces #[serde(deny_unknown_fields)] safety: NEVER injects unknown reasoning fields
// onto `upsert_bot`, `upsert_group`, `create_session`, or `send_message` wire payloads.
// Where `FallbackSlot.effort` or `select_turn_model.effort` exists natively in `@hexagon/protocol-ts`,
// callers write those wire fields directly AND mirror here for honest session-start application.
import type {
  AgentBackendStatus,
  BackendId,
  Bot,
  BotId,
  FallbackChain,
  GroupId,
} from '@hexagon/protocol-ts'
import { normalizeReasoningEffort, resolveVendorReasoning } from './vendorReasoning'

const STORAGE_KEY = 'hexagon:v1:bot-reasoning-prefs'

export interface StoredRouteReasoningPref {
  backendId: BackendId
  modelId: string
  effort: string | null
  updatedAtMs: number
}

interface PrefStoreShape {
  byBotId: Record<string, StoredRouteReasoningPref>
  byGroupId: Record<string, StoredRouteReasoningPref>
}

function emptyStore(): PrefStoreShape {
  return { byBotId: {}, byGroupId: {} }
}

function readStore(): PrefStoreShape {
  if (typeof window === 'undefined' || !window.localStorage) return emptyStore()
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return emptyStore()
    const parsed = JSON.parse(raw) as Partial<PrefStoreShape>
    return {
      byBotId: parsed.byBotId && typeof parsed.byBotId === 'object' ? parsed.byBotId : {},
      byGroupId: parsed.byGroupId && typeof parsed.byGroupId === 'object' ? parsed.byGroupId : {},
    }
  } catch {
    return emptyStore()
  }
}

function writeStore(next: PrefStoreShape): void {
  if (typeof window === 'undefined' || !window.localStorage) return
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    // ignore quota / restricted storage
  }
}

export function getBotReasoningPref(botId: BotId): StoredRouteReasoningPref | null {
  return readStore().byBotId[botId] ?? null
}

export function setBotReasoningPref(
  botId: BotId,
  pref: { backendId: BackendId; modelId: string; effort: string | null },
): void {
  const store = readStore()
  store.byBotId[botId] = {
    backendId: pref.backendId,
    modelId: pref.modelId,
    effort: pref.effort,
    updatedAtMs: Date.now(),
  }
  writeStore(store)
}

export function clearBotReasoningPref(botId: BotId): void {
  const store = readStore()
  if (botId in store.byBotId) {
    delete store.byBotId[botId]
    writeStore(store)
  }
}

export function getGroupReasoningPref(groupId: GroupId): StoredRouteReasoningPref | null {
  return readStore().byGroupId[groupId] ?? null
}

export function setGroupReasoningPref(
  groupId: GroupId,
  pref: { backendId: BackendId; modelId: string; effort: string | null },
): void {
  const store = readStore()
  store.byGroupId[groupId] = {
    backendId: pref.backendId,
    modelId: pref.modelId,
    effort: pref.effort,
    updatedAtMs: Date.now(),
  }
  writeStore(store)
}

export function resetAllBotReasoningPrefs(): void {
  if (typeof window === 'undefined' || !window.localStorage) return
  try {
    window.localStorage.removeItem(STORAGE_KEY)
  } catch {
    // ignore
  }
}

/**
 * Resolves a Bot's effective primary `(backendId, modelId, effort)` route:
 * prefers authoritative `FallbackChain.slots[0]` (which natively carries `effort?: string | null`),
 * falling back cleanly to local `botReasoningPrefs` and ready backends.
 */
export function resolveEffectiveBotRoute(
  bot: Bot | null | undefined,
  fallbackChains: readonly FallbackChain[],
  backends: readonly AgentBackendStatus[],
): { backendId: BackendId; modelId: string; effort: string | null } {
  const chain = bot ? fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id) : undefined
  const slot0 = chain?.slots[0]
  const localPref = bot ? getBotReasoningPref(bot.bot_id) : null

  const backendId = slot0?.backend_id ?? localPref?.backendId ?? backends[0]?.backend_id ?? 'claude-code'
  const backend = backends.find((b) => b.backend_id === backendId) ?? backends[0]
  const modelId =
    slot0?.model_id ??
    localPref?.modelId ??
    backend?.available_models[0] ??
    'default'
  const descriptor =
    backend?.model_descriptors?.find((m) => m.id === modelId) ?? { id: modelId }
  const spec = resolveVendorReasoning(descriptor, backendId, backend?.brand_key)
  const rawEffort =
    slot0 && slot0.effort !== undefined
      ? slot0.effort
      : localPref && localPref.backendId === backendId && localPref.modelId === modelId
        ? localPref.effort
        : null
  const effort = spec.supported ? normalizeReasoningEffort(spec, rawEffort) : null

  return { backendId, modelId, effort }
}
