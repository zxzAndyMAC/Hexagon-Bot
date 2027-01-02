// D82-UI-CURE (P0-1 / INV-D82-01) + V411 §8 (INV-V411-SEC8-04..10):
// Pure multi-page session snapshot hydrator with seamless >32 KiB assistant full-text chunk reassembly.
// Preserves strictly 1 RPC for non-truncated sessions with <=32 KiB messages, loops monotonically by
// `since_seq` when `truncated === true`, preserves Page 1 `proposed_plans`, and reassembles sidecar
// full-text tails via `read_timeline_entry_text_chunk` with fail-closed bounds & SHA-256 verification.
import {
  MAX_ASSISTANT_FULL_TEXT_BYTES,
  MAX_TIMELINE_TEXT_CHUNK_BYTES,
  type CanonicalSessionSnapshot,
  type ProposedPlanCard,
  type SessionId,
  type TimelineEntry,
} from '@hexagon/protocol-ts'
import { sha256Hex } from '@/lib/sha256'
import type { HexClient } from '@/transport'

export interface EntryFullTextHydrationError {
  seq: number
  code: string
  message: string
}

export interface HydrateEntryFullTextResult {
  entry: TimelineEntry
  hydrated: boolean
  error: EntryFullTextHydrationError | null
}

export interface LoadFullSessionSnapshotOptions {
  isStale?: () => boolean
  maxPages?: number
  onBaseSnapshot?: (snapshot: CanonicalSessionSnapshot) => void
  onHydrationErrors?: (errors: Record<number, EntryFullTextHydrationError>) => void
}

export interface LiveTurnLengthHint {
  turn_id: string
  text: string
}

const DEFAULT_MAX_PAGES = 64
const MAX_TEXT_CHUNK_ITERATIONS = 32
const MAX_VERIFIED_FULL_TEXT_ENTRIES = 24
const MAX_VERIFIED_FULL_TEXT_BYTES = 4 * 1024 * 1024
const SHA256_HEX_RE = /^[0-9a-f]{64}$/i
const utf8Encoder = new TextEncoder()

interface VerifiedFullTextCacheEntry {
  sessionId: SessionId
  seq: number
  sha256: string
  text: string
  byteLength: number
}

const verifiedFullTextLru = new Map<string, VerifiedFullTextCacheEntry>()
let verifiedFullTextTotalBytes = 0

function makeVerifiedCacheKey(sessionId: SessionId, seq: number, sha256Lower: string): string {
  return `${sessionId}:${seq}:${sha256Lower}`
}

function putVerifiedFullTextCache(
  sessionId: SessionId,
  seq: number,
  sha256Lower: string,
  text: string,
  byteLength: number,
): void {
  if (byteLength <= 0 || byteLength > MAX_VERIFIED_FULL_TEXT_BYTES) return
  const key = makeVerifiedCacheKey(sessionId, seq, sha256Lower)
  const prev = verifiedFullTextLru.get(key)
  if (prev) {
    verifiedFullTextTotalBytes -= prev.byteLength
    verifiedFullTextLru.delete(key)
  }
  while (
    verifiedFullTextLru.size >= MAX_VERIFIED_FULL_TEXT_ENTRIES ||
    verifiedFullTextTotalBytes + byteLength > MAX_VERIFIED_FULL_TEXT_BYTES
  ) {
    const oldest = verifiedFullTextLru.entries().next().value as
      | [string, VerifiedFullTextCacheEntry]
      | undefined
    if (!oldest) break
    verifiedFullTextTotalBytes -= oldest[1].byteLength
    verifiedFullTextLru.delete(oldest[0])
  }
  verifiedFullTextLru.set(key, { sessionId, seq, sha256: sha256Lower, text, byteLength })
  verifiedFullTextTotalBytes += byteLength
}

function getVerifiedFullTextCache(
  sessionId: SessionId,
  seq: number,
  sha256Lower: string,
  expectedBytes: number,
): string | null {
  const key = makeVerifiedCacheKey(sessionId, seq, sha256Lower)
  const found = verifiedFullTextLru.get(key)
  if (!found || found.byteLength !== expectedBytes) return null
  verifiedFullTextLru.delete(key)
  verifiedFullTextLru.set(key, found)
  return found.text
}

export function clearVerifiedFullTextCacheForSession(sessionId: SessionId): void {
  for (const [key, item] of verifiedFullTextLru.entries()) {
    if (item.sessionId === sessionId) {
      verifiedFullTextTotalBytes -= item.byteLength
      verifiedFullTextLru.delete(key)
    }
  }
}

export function clearAllVerifiedFullTextCache(): void {
  verifiedFullTextLru.clear()
  verifiedFullTextTotalBytes = 0
}

export function getVerifiedFullTextCacheStats(): { entries: number; bytes: number } {
  return { entries: verifiedFullTextLru.size, bytes: verifiedFullTextTotalBytes }
}

/**
 * Shallow-clones a base snapshot and backfills any truncated assistant entries whose SHA-256
 * verified full text is already present in the bounded LRU, WITHOUT mutating `snapshot`.
 */
function backfillBaseSnapshotFromVerifiedCache(
  sessionId: SessionId,
  snapshot: CanonicalSessionSnapshot,
): CanonicalSessionSnapshot {
  let changed = false
  const nextEntries = snapshot.entries.map((entry) => {
    if (entry.kind.kind !== 'assistant_message') return entry
    const fullBytes = entry.kind.full_text_bytes
    const expectedShaRaw = entry.kind.full_text_sha256 ?? null
    if (
      fullBytes == null ||
      !expectedShaRaw ||
      !SHA256_HEX_RE.test(expectedShaRaw) ||
      utf8ByteLength(entry.kind.text) >= fullBytes
    ) {
      return entry
    }
    const cachedText = getVerifiedFullTextCache(
      sessionId,
      entry.seq,
      expectedShaRaw.toLowerCase(),
      fullBytes,
    )
    if (cachedText === null) return entry
    changed = true
    return {
      ...entry,
      kind: {
        ...entry.kind,
        text: cachedText,
      },
    }
  })
  return changed ? { ...snapshot, entries: nextEntries } : snapshot
}

/**
 * Returns true when `baseSnap` contains a truncated `>32 KiB` assistant prefix that would shrink
 * an already-rendered fuller persisted entry in `prevSnap` or an active `liveTurn` bubble.
 */
export function hasShrinkingTruncatedEntry(
  baseSnap: CanonicalSessionSnapshot,
  prevSnap: CanonicalSessionSnapshot | null | undefined,
  activeLiveTurns?: readonly LiveTurnLengthHint[] | LiveTurnLengthHint | null,
): boolean {
  const liveList: readonly LiveTurnLengthHint[] = !activeLiveTurns
    ? []
    : Array.isArray(activeLiveTurns)
      ? activeLiveTurns
      : [activeLiveTurns]

  for (const entry of baseSnap.entries) {
    if (entry.kind.kind !== 'assistant_message') continue
    const fullBytes = entry.kind.full_text_bytes
    if (fullBytes == null) continue
    const baseBytes = utf8ByteLength(entry.kind.text)
    if (baseBytes >= fullBytes) continue

    if (prevSnap) {
      const prevEntry = prevSnap.entries.find(
        (e) => e.seq === entry.seq && e.kind.kind === 'assistant_message',
      )
      if (
        prevEntry &&
        prevEntry.kind.kind === 'assistant_message' &&
        utf8ByteLength(prevEntry.kind.text) > baseBytes
      ) {
        return true
      }
    }

    if (entry.kind.turn_id && liveList.length > 0) {
      for (const live of liveList) {
        if (live.turn_id === entry.kind.turn_id && utf8ByteLength(live.text) > baseBytes) {
          return true
        }
      }
    }
  }
  return false
}

export function isEntryFullTextPending(
  entry: TimelineEntry,
  hasHydrationError = false,
): boolean {
  if (hasHydrationError || entry.kind.kind !== 'assistant_message') return false
  const fullBytes = entry.kind.full_text_bytes
  if (fullBytes == null || fullBytes <= 0) return false
  return utf8ByteLength(entry.kind.text) < fullBytes
}

function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).length
}

function maxEntrySeq(entries: readonly TimelineEntry[]): number | null {
  if (entries.length === 0) return null
  let max = entries[0].seq
  for (let i = 1; i < entries.length; i += 1) {
    if (entries[i].seq > max) max = entries[i].seq
  }
  return max
}

export async function hydrateSingleAssistantFullTextEntry(
  client: HexClient,
  sessionId: SessionId,
  entry: TimelineEntry,
  isStale?: () => boolean,
): Promise<HydrateEntryFullTextResult> {
  if (entry.kind.kind !== 'assistant_message') {
    return { entry, hydrated: false, error: null }
  }
  const fullTextBytes = entry.kind.full_text_bytes
  if (fullTextBytes == null) {
    return { entry, hydrated: false, error: null }
  }
  const fail = (code: string, message: string): HydrateEntryFullTextResult => ({
    entry,
    hydrated: false,
    error: { seq: entry.seq, code, message },
  })
  if (
    !Number.isInteger(entry.seq) ||
    entry.seq < 1 ||
    typeof fullTextBytes !== 'number' ||
    !Number.isInteger(fullTextBytes) ||
    fullTextBytes <= 0 ||
    fullTextBytes > MAX_ASSISTANT_FULL_TEXT_BYTES
  ) {
    return fail('invalid_full_text_metadata', 'Invalid full-text metadata')
  }

  const expectedShaRaw = entry.kind.full_text_sha256 ?? null
  if (expectedShaRaw !== null && !SHA256_HEX_RE.test(expectedShaRaw)) {
    return fail('invalid_full_text_sha256', 'Invalid expected SHA-256 metadata')
  }
  const expectedSha256 = expectedShaRaw ? expectedShaRaw.toLowerCase() : null

  try {
    let offset = utf8ByteLength(entry.kind.text)
    if (offset > fullTextBytes) {
      return fail('invalid_full_text_offset', 'Prefix length exceeds declared full-text bytes')
    }
    if (offset === fullTextBytes) {
      return { entry, hydrated: false, error: null }
    }

    const parts: string[] = [entry.kind.text]
    let seenContentSha256: string | null = null
    let iterations = 0
    let completed = false

    while (offset < fullTextBytes && iterations < MAX_TEXT_CHUNK_ITERATIONS) {
      if (isStale?.()) return { entry, hydrated: false, error: null }
      if (offset > MAX_ASSISTANT_FULL_TEXT_BYTES) {
        return fail('full_text_offset_overflow', 'Full-text chunk offset exceeded limit')
      }
      iterations += 1

      const res = await client.query({
        op: 'read_timeline_entry_text_chunk',
        session_id: sessionId,
        seq: entry.seq,
        offset,
        max_bytes: MAX_TIMELINE_TEXT_CHUNK_BYTES,
      })

      if (isStale?.()) return { entry, hydrated: false, error: null }
      if (
        res.op !== 'timeline_entry_text_chunk' ||
        res.session_id !== sessionId ||
        res.seq !== entry.seq ||
        res.offset !== offset ||
        res.total_bytes !== fullTextBytes ||
        typeof res.text_chunk !== 'string' ||
        typeof res.content_sha256 !== 'string' ||
        !SHA256_HEX_RE.test(res.content_sha256) ||
        typeof res.done !== 'boolean'
      ) {
        return fail('invalid_text_chunk', 'Malformed full-text chunk response')
      }

      const chunkSha = res.content_sha256.toLowerCase()
      if (expectedSha256 !== null && chunkSha !== expectedSha256) {
        return fail('sha256_mismatch', 'Chunk SHA-256 metadata mismatch')
      }
      if (seenContentSha256 === null) {
        seenContentSha256 = chunkSha
      } else if (chunkSha !== seenContentSha256) {
        return fail('sha256_mismatch', 'Inconsistent chunk SHA-256 metadata across chunks')
      }

      const chunkUtf8Bytes = utf8ByteLength(res.text_chunk)
      if (chunkUtf8Bytes > MAX_TIMELINE_TEXT_CHUNK_BYTES) {
        return fail('chunk_oversized', 'Received oversized full-text chunk')
      }
      const endOffset = offset + chunkUtf8Bytes

      if (!res.done) {
        if (
          chunkUtf8Bytes <= 0 ||
          typeof res.next_offset !== 'number' ||
          !Number.isInteger(res.next_offset) ||
          res.next_offset !== endOffset ||
          res.next_offset <= offset ||
          res.next_offset >= res.total_bytes
        ) {
          return fail('invalid_next_offset', 'Invalid next_offset in full-text chunk')
        }
        parts.push(res.text_chunk)
        offset = res.next_offset
      } else {
        if (res.next_offset != null || endOffset !== res.total_bytes) {
          return fail('invalid_terminal_chunk', 'Terminal full-text chunk length mismatch')
        }
        parts.push(res.text_chunk)
        offset = endOffset
        completed = true
        break
      }
    }

    if (!completed || offset !== fullTextBytes) {
      return fail('chunk_incomplete', 'Full-text hydration did not complete within chunk limit')
    }

    const assembled = parts.join('')
    const assembledBytes = utf8Encoder.encode(assembled)
    if (assembledBytes.length !== fullTextBytes) {
      return fail('byte_length_mismatch', 'Reassembled full-text byte length mismatch')
    }

    const targetSha256 = expectedSha256 ?? seenContentSha256
    if (targetSha256 !== null) {
      const actualSha256 = sha256Hex(assembledBytes)
      if (actualSha256 !== targetSha256) {
        return fail('sha256_mismatch', 'Reassembled full-text SHA-256 verification failed')
      }
      putVerifiedFullTextCache(sessionId, entry.seq, targetSha256, assembled, assembledBytes.length)
    }

    return {
      entry: {
        ...entry,
        kind: {
          ...entry.kind,
          text: assembled,
        },
      },
      hydrated: true,
      error: null,
    }
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err)
    return fail('chunk_fetch_failed', message || 'Failed to fetch full-text chunk')
  }
}

async function hydrateSnapshotEntries(
  client: HexClient,
  sessionId: SessionId,
  snapshot: CanonicalSessionSnapshot,
  opts?: Pick<LoadFullSessionSnapshotOptions, 'isStale' | 'onHydrationErrors'>,
): Promise<CanonicalSessionSnapshot> {
  const hasFullTextEntries = snapshot.entries.some(
    (e) => e.kind.kind === 'assistant_message' && e.kind.full_text_bytes != null,
  )
  if (!hasFullTextEntries) {
    if (!opts?.isStale?.()) opts?.onHydrationErrors?.({})
    return snapshot
  }

  let changed = false
  const nextEntries: TimelineEntry[] = []
  const errors: Record<number, EntryFullTextHydrationError> = {}
  for (const entry of snapshot.entries) {
    if (opts?.isStale?.()) return snapshot
    try {
      const result = await hydrateSingleAssistantFullTextEntry(client, sessionId, entry, opts?.isStale)
      if (result.hydrated) changed = true
      if (result.error) errors[entry.seq] = result.error
      nextEntries.push(result.entry)
    } catch (err) {
      errors[entry.seq] = {
        seq: entry.seq,
        code: 'chunk_fetch_failed',
        message: err instanceof Error ? err.message : String(err),
      }
      nextEntries.push(entry)
    }
  }
  if (!opts?.isStale?.()) {
    opts?.onHydrationErrors?.(errors)
  }
  return changed ? { ...snapshot, entries: nextEntries } : snapshot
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
  if (opts?.isStale?.()) {
    return firstPage
  }
  if (!firstPage.truncated) {
    opts?.onBaseSnapshot?.(backfillBaseSnapshotFromVerifiedCache(sessionId, firstPage))
    return hydrateSnapshotEntries(client, sessionId, firstPage, opts)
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
  const mergedSnapshot: CanonicalSessionSnapshot = {
    ...latestPage,
    from_seq: initialFromSeq,
    entries: mergedEntries,
    truncated: forcedTruncated ? true : latestPage.truncated,
    ...(proposedPlans !== undefined ? { proposed_plans: proposedPlans } : {}),
  }
  if (opts?.isStale?.()) return mergedSnapshot
  opts?.onBaseSnapshot?.(backfillBaseSnapshotFromVerifiedCache(sessionId, mergedSnapshot))
  return hydrateSnapshotEntries(client, sessionId, mergedSnapshot, opts)
}
