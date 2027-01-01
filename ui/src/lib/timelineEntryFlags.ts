// Strict zero-any additive field readers for V414 §6 TimelineEntryKind extensions
// (`steered_turn_id` on user_message and `interrupted` on assistant_message).
// Compiles cleanly both before and after @hexagon/protocol-ts bindings are updated.
import type { TimelineEntry, TimelineEntryKind, TurnId } from '@hexagon/protocol-ts'

type SteeredUserExtension = { steered_turn_id?: TurnId | null }
type InterruptedAssistantExtension = { interrupted?: boolean }

export function getSteeredTurnId(kind: TimelineEntryKind): TurnId | null {
  if (kind.kind !== 'user_message') return null
  const raw = (kind as TimelineEntryKind & SteeredUserExtension).steered_turn_id
  return typeof raw === 'string' && raw.length > 0 ? raw : null
}

export function isInterruptedAssistant(kind: TimelineEntryKind): boolean {
  if (kind.kind !== 'assistant_message') return false
  return (kind as TimelineEntryKind & InterruptedAssistantExtension).interrupted === true
}

/**
 * V415 §4 (INV-V415-SEC4) + D65 handoff compatibility:
 * Returns true when `liveTurn` is already superseded by a persisted assistant entry.
 * - For non-streaming (`completed`/`failed`/`cancelled`) turns, any persisted assistant entry for `turn_id` suffices.
 * - For actively `streaming` turns, an interrupted pre-steer segment (`interrupted: true` or preceding a
 *   `steered_turn_id === turn_id` entry) NEVER hides the post-steer `LiveTurnMessageItem`; only a
 *   non-interrupted assistant entry after the latest steer boundary deduplicates the live bubble.
 */
export function hasPersistedLiveTurnFinalEntry(
  entries: readonly TimelineEntry[],
  liveTurn: { turn_id: TurnId; status?: 'streaming' | 'completed' | 'failed' | 'cancelled' } | null | undefined,
): boolean {
  if (!liveTurn) return false
  let lastSteerSeq = -1
  let hasAnyMatchingAssistant = false
  let hasFinalPostSteerAssistant = false
  for (const e of entries) {
    if (getSteeredTurnId(e.kind) === liveTurn.turn_id && e.seq > lastSteerSeq) {
      lastSteerSeq = e.seq
    }
  }
  for (const e of entries) {
    if (e.kind.kind === 'assistant_message' && e.kind.turn_id === liveTurn.turn_id) {
      hasAnyMatchingAssistant = true
      if (e.seq > lastSteerSeq && !isInterruptedAssistant(e.kind)) {
        hasFinalPostSteerAssistant = true
      }
    }
  }
  if (!hasAnyMatchingAssistant) return false
  if (liveTurn.status !== 'streaming') return true
  return hasFinalPostSteerAssistant
}
