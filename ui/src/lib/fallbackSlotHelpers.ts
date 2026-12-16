// Pure FallbackSlot wire-effort sanitization & (backend_id, model_id) deduplication helpers (<= 90L).
// Aligns with hex-daemon `catalog.rs:161-163`, `providers.rs:589-594`, and `selection.rs:287-350`.
import type { AgentBackendStatus, FallbackSlot } from '@hexagon/protocol-ts'
import { toDaemonWireEffort } from '@/lib/vendorReasoning'

/**
 * Resolves a wire-safe `FallbackSlot.effort` value for the active transport mode:
 * - `'demo'`: passes through `requestedEffort ?? null` for full interactive preview.
 * - `'tauri'`: strictly validates against the authoritative `ModelDescriptor.effort_spec` via
 *   `toDaemonWireEffort` (fail-closed -> `null` for unknown/unsupported/non-wire values).
 */
export function resolveWireSlotEffort(
  clientMode: 'demo' | 'tauri',
  backends: readonly AgentBackendStatus[],
  backendId: string,
  modelId: string,
  requestedEffort: string | null | undefined,
): string | null {
  if (clientMode === 'demo') return requestedEffort ?? null
  const backend = backends.find((b) => b.backend_id === backendId)
  const modelDesc = backend?.model_descriptors?.find((m) => m.id === modelId) ?? null
  return toDaemonWireEffort(modelDesc, requestedEffort)
}

/**
 * Deduplicates FallbackSlots by composite `(backend_id, model_id)` key, preserving first-occurrence
 * order so `upsert_fallback_chain` / `confirm_compose_draft` never violate `catalog.rs:161-163`.
 */
export function dedupeFallbackSlots(slots: readonly FallbackSlot[]): FallbackSlot[] {
  const seen = new Set<string>()
  const out: FallbackSlot[] = []
  for (const slot of slots) {
    const key = `${slot.backend_id}\u0000${slot.model_id}`
    if (seen.has(key)) continue
    seen.add(key)
    out.push(slot)
  }
  return out
}

/**
 * Deduplicates `(backend_id, model_id)` pairs and sanitizes every slot's `effort` for wire safety.
 */
export function sanitizeSlotsForWire(
  clientMode: 'demo' | 'tauri',
  backends: readonly AgentBackendStatus[],
  slots: readonly FallbackSlot[],
): FallbackSlot[] {
  return dedupeFallbackSlots(slots).map((slot) => ({
    ...slot,
    effort: resolveWireSlotEffort(clientMode, backends, slot.backend_id, slot.model_id, slot.effort),
  }))
}
