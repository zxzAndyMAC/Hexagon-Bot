// Strict zero-any additive field readers for V414 §6 TimelineEntryKind extensions
// (`steered_turn_id` on user_message and `interrupted` on assistant_message).
// Compiles cleanly both before and after @hexagon/protocol-ts bindings are updated.
import type { TimelineEntryKind, TurnId } from '@hexagon/protocol-ts'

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
