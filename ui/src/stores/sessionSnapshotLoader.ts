// D82-UI-CURE (P0-1 / INV-D82-01): Pure multi-page session snapshot hydrator (<= 120 lines).
// Preserves strictly 1 RPC for non-truncated sessions, loops monotonically by `since_seq`
// when `truncated === true`, preserves Page 1 `proposed_plans` against continuation-page drops,
// guards against non-advancing cursors/infinite loops, and retains partial progress with
// `truncated: true` if a continuation page fails.
import type {
  CanonicalSessionSnapshot,
  ProposedPlanCard,
  SessionId,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import type { HexClient } from '@/transport'

export interface LoadFullSessionSnapshotOptions {
  isStale?: () => boolean
  maxPages?: number
}

const DEFAULT_MAX_PAGES = 64

function maxEntrySeq(entries: readonly TimelineEntry[]): number | null {
  if (entries.length === 0) return null
  let max = entries[0].seq
  for (let i = 1; i < entries.length; i += 1) {
    if (entries[i].seq > max) max = entries[i].seq
  }
  return max
}

export async function loadFullSessionSnapshot(
  client: HexClient,
  sessionId: SessionId,
  opts?: LoadFullSessionSnapshotOptions,
): Promise<CanonicalSessionSnapshot | null> {
  const maxPages = Math.max(1, opts?.maxPages ?? DEFAULT_MAX_PAGES)
  const firstRes = await client.query({
    op: 'load_session',
    session_id: sessionId,
    since_seq: null,
    limit: null,
  })
  if (firstRes.op !== 'session_loaded') return null

  const firstPage = firstRes.snapshot
  if (!firstPage.truncated || opts?.isStale?.()) {
    return firstPage
  }

  const entryMap = new Map<number, TimelineEntry>()
  for (const entry of firstPage.entries) {
    entryMap.set(entry.seq, entry)
  }

  const initialFromSeq = firstPage.from_seq
  let latestPage = firstPage
  let proposedPlans: ProposedPlanCard[] | undefined = firstPage.proposed_plans
  let prevCursor = -1
  let pagesFetched = 1
  let forcedTruncated = false

  while (latestPage.truncated) {
    if (pagesFetched >= maxPages || opts?.isStale?.()) {
      forcedTruncated = true
      break
    }

    const nextCursor = maxEntrySeq(latestPage.entries)
    if (nextCursor === null || nextCursor <= prevCursor) {
      forcedTruncated = true
      break
    }
    prevCursor = nextCursor

    let nextRes: Awaited<ReturnType<HexClient['query']>>
    try {
      nextRes = await client.query({
        op: 'load_session',
        session_id: sessionId,
        since_seq: nextCursor,
        limit: null,
      })
    } catch {
      forcedTruncated = true
      break
    }

    pagesFetched += 1
    if (opts?.isStale?.() || nextRes.op !== 'session_loaded') {
      forcedTruncated = true
      break
    }

    const nextPage = nextRes.snapshot
    for (const entry of nextPage.entries) {
      entryMap.set(entry.seq, entry)
    }

    latestPage = nextPage
    if (nextPage.proposed_plans && nextPage.proposed_plans.length > 0) {
      proposedPlans = nextPage.proposed_plans
    }
  }

  const mergedEntries = [...entryMap.values()].sort((a, b) => a.seq - b.seq)
  return {
    ...latestPage,
    from_seq: initialFromSeq,
    entries: mergedEntries,
    truncated: forcedTruncated ? true : latestPage.truncated,
    ...(proposedPlans !== undefined ? { proposed_plans: proposedPlans } : {}),
  }
}
