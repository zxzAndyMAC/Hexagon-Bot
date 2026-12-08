// I08: local agent IDs can have simultaneous child turns with the same call number.
// Legacy frames keep their original key until the originating host includes the turn.
export function liveTurnKey(agent: string, turn?: number | null) {
  return turn == null ? agent : JSON.stringify([agent, turn])
}

export function liveTurnOwner(key: string): string {
  if (!key.startsWith('[')) return key
  try {
    const pair: unknown = JSON.parse(key)
    if (Array.isArray(pair) && pair.length === 2 && typeof pair[0] === 'string' && Number.isSafeInteger(pair[1]))
      return pair[0]
  } catch {
    /* Legacy agent ID. */
  }
  return key
}
