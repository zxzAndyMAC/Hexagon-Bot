// V415 §9 (INV-V415-SEC9-01..06): Cross-process scroll anchor persistence with strict
// allowlist sanitization (ZERO chat textPrefix / titles ever written to or read from storage).
import type { ContentBlockAnchor } from '@/lib/liveSettleScrollAnchor'

export const SCROLL_ANCHORS_STORAGE_KEY = 'hexagon.scrollAnchors.v1' as const
export const SCROLL_ANCHOR_PERSIST_CAP = 64 as const
export const SCROLL_ANCHOR_PERSIST_DEBOUNCE_MS = 250 as const

export const ALLOWED_PERSISTED_BLOCK_TAGS: ReadonlySet<string> = new Set([
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'p',
  'pre',
  'blockquote',
  'table',
  'ul',
  'ol',
  'hr',
  'article',
  'div',
  'section',
])

const SAFE_ID_RE = /^[A-Za-z0-9_.:/@-]{1,128}$/

export interface PersistedBlockAnchor {
  seq: number | null
  turnId: string | null
  blockIndex: number
  tagName: string
  offsetTopPx: number
}

export interface PersistedScrollAnchor {
  isAtBottom: boolean
  scrollTop: number
  topIndex: number | null
  topSeq: number | null
  topSeqOffsetPx: number | null
  blockAnchor: PersistedBlockAnchor | null
}

export interface PersistableSessionScrollAnchor {
  scrollTop: number
  isAtBottom: boolean
  topIndex: number | null
  topSeq: number | null
  topSeqOffsetPx?: number | null
  hasNewContent?: boolean
  blockAnchor?: ContentBlockAnchor | null
}

interface PersistedScrollAnchorsPayloadV1 {
  v: 1
  entries: Array<[string, PersistedScrollAnchor]>
}

function asFiniteNonNeg(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

function asFiniteIntOrNull(value: unknown): number | null {
  if (value == null) return null
  return typeof value === 'number' && Number.isFinite(value) ? Math.trunc(value) : null
}

function asFiniteNumOrNull(value: unknown): number | null {
  if (value == null) return null
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

function asSafeIdOrNull(value: unknown): string | null {
  if (value == null) return null
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return SAFE_ID_RE.test(trimmed) ? trimmed : null
}

function sanitizePersistedBlockAnchor(raw: unknown): PersistedBlockAnchor | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const rec = raw as Record<string, unknown>
  const seq = asFiniteIntOrNull(rec.seq)
  const turnId = asSafeIdOrNull(rec.turnId)
  if (seq === null && turnId === null) return null
  const blockIndexRaw = rec.blockIndex
  if (typeof blockIndexRaw !== 'number' || !Number.isFinite(blockIndexRaw)) return null
  const blockIndex = Math.trunc(blockIndexRaw)
  if (blockIndex < -1) return null
  const tagRaw = typeof rec.tagName === 'string' ? rec.tagName.trim().toLowerCase() : ''
  if (!ALLOWED_PERSISTED_BLOCK_TAGS.has(tagRaw)) return null
  const offsetRaw = rec.offsetTopPx
  if (typeof offsetRaw !== 'number' || !Number.isFinite(offsetRaw)) return null
  return {
    seq,
    turnId,
    blockIndex,
    tagName: tagRaw,
    offsetTopPx: Math.round(offsetRaw),
  }
}

export function sanitizeScrollAnchorForStorage(raw: unknown): PersistedScrollAnchor | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const rec = raw as Record<string, unknown>
  if (typeof rec.isAtBottom !== 'boolean') return null
  const scrollTop = asFiniteNonNeg(rec.scrollTop)
  if (scrollTop === null) return null
  if (rec.isAtBottom) {
    return {
      isAtBottom: true,
      scrollTop,
      topIndex: null,
      topSeq: null,
      topSeqOffsetPx: null,
      blockAnchor: null,
    }
  }
  const topIndex = asFiniteIntOrNull(rec.topIndex)
  const topSeq = asFiniteIntOrNull(rec.topSeq)
  const topSeqOffsetPx = asFiniteNumOrNull(rec.topSeqOffsetPx)
  const blockAnchor = sanitizePersistedBlockAnchor(rec.blockAnchor)
  return {
    isAtBottom: false,
    scrollTop,
    topIndex,
    topSeq,
    topSeqOffsetPx: topSeqOffsetPx !== null ? Math.round(topSeqOffsetPx) : null,
    blockAnchor,
  }
}

function hydrateAnchorFromPersisted(persisted: PersistedScrollAnchor): PersistableSessionScrollAnchor {
  if (persisted.isAtBottom) {
    return {
      isAtBottom: true,
      scrollTop: persisted.scrollTop,
      topIndex: null,
      topSeq: null,
      topSeqOffsetPx: null,
      blockAnchor: null,
    }
  }
  return {
    isAtBottom: false,
    scrollTop: persisted.scrollTop,
    topIndex: persisted.topIndex,
    topSeq: persisted.topSeq,
    ...(persisted.topSeqOffsetPx !== null ? { topSeqOffsetPx: persisted.topSeqOffsetPx } : {}),
    ...(persisted.blockAnchor !== null
      ? {
          blockAnchor: {
            seq: persisted.blockAnchor.seq,
            turnId: persisted.blockAnchor.turnId,
            blockIndex: persisted.blockAnchor.blockIndex,
            tagName: persisted.blockAnchor.tagName,
            textPrefix: '',
            offsetTopPx: persisted.blockAnchor.offsetTopPx,
          },
        }
      : {}),
  }
}

export function loadPersistedScrollAnchors(): Map<string, PersistableSessionScrollAnchor> {
  const out = new Map<string, PersistableSessionScrollAnchor>()
  try {
    if (typeof localStorage === 'undefined') return out
    const raw = localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)
    if (!raw) return out
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return out
    const payload = parsed as Partial<PersistedScrollAnchorsPayloadV1>
    if (payload.v !== 1 || !Array.isArray(payload.entries)) return out
    for (const pair of payload.entries) {
      if (!Array.isArray(pair) || pair.length !== 2) continue
      const sid = asSafeIdOrNull(pair[0])
      if (!sid) continue
      const sanitized = sanitizeScrollAnchorForStorage(pair[1])
      if (!sanitized) continue
      out.delete(sid)
      out.set(sid, hydrateAnchorFromPersisted(sanitized))
    }
    while (out.size > SCROLL_ANCHOR_PERSIST_CAP) {
      const oldest = out.keys().next().value
      if (oldest === undefined) break
      out.delete(oldest)
    }
  } catch {
    // Restricted WebView or corrupted storage: fail safely with empty map.
  }
  return out
}

function writeScrollAnchorsSnapshot(
  map: ReadonlyMap<string, PersistableSessionScrollAnchor>,
): void {
  try {
    if (typeof localStorage === 'undefined') return
    const entries: Array<[string, PersistedScrollAnchor]> = []
    for (const [rawSid, anchor] of map.entries()) {
      const sid = asSafeIdOrNull(rawSid)
      if (!sid) continue
      const sanitized = sanitizeScrollAnchorForStorage(anchor)
      if (!sanitized) continue
      entries.push([sid, sanitized])
    }
    const capped =
      entries.length > SCROLL_ANCHOR_PERSIST_CAP
        ? entries.slice(entries.length - SCROLL_ANCHOR_PERSIST_CAP)
        : entries
    const payload: PersistedScrollAnchorsPayloadV1 = { v: 1, entries: capped }
    localStorage.setItem(SCROLL_ANCHORS_STORAGE_KEY, JSON.stringify(payload))
  } catch {
    // Ignore storage quota or restricted WebView errors.
  }
}

let pendingPersistTimer: ReturnType<typeof setTimeout> | null = null
let pendingDirty = false
let activeSourceGetter: (() => ReadonlyMap<string, PersistableSessionScrollAnchor>) | null = null
let lifecycleListenersBound = false

function bindLifecycleFlushListeners(): void {
  if (lifecycleListenersBound) return
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  lifecycleListenersBound = true
  const onFlushSignal = () => {
    if (pendingDirty || pendingPersistTimer !== null) {
      flushPersistedScrollAnchorsNow()
    }
  }
  const onVisibilityChange = () => {
    if (document.visibilityState === 'hidden') onFlushSignal()
  }
  document.addEventListener('visibilitychange', onVisibilityChange)
  window.addEventListener('pagehide', onFlushSignal)
  window.addEventListener('beforeunload', onFlushSignal)
  window.addEventListener('hex://flush-drafts', onFlushSignal)
  if ('__TAURI_INTERNALS__' in window) {
    void import('@tauri-apps/api/event')
      .then(({ listen }) => listen('hex://flush-drafts', onFlushSignal))
      .catch(() => {})
  }
}

export function registerScrollAnchorPersistenceSource(
  getter: () => ReadonlyMap<string, PersistableSessionScrollAnchor>,
): void {
  activeSourceGetter = getter
  bindLifecycleFlushListeners()
}

export function cancelPendingScrollAnchorPersist(): void {
  if (pendingPersistTimer !== null) {
    clearTimeout(pendingPersistTimer)
    pendingPersistTimer = null
  }
  pendingDirty = false
}

export function flushPersistedScrollAnchorsNow(
  explicitMap?: ReadonlyMap<string, PersistableSessionScrollAnchor>,
): void {
  if (pendingPersistTimer !== null) {
    clearTimeout(pendingPersistTimer)
    pendingPersistTimer = null
  }
  pendingDirty = false
  const map = explicitMap ?? activeSourceGetter?.()
  if (!map) return
  writeScrollAnchorsSnapshot(map)
}

export function schedulePersistScrollAnchors(
  explicitMap?: ReadonlyMap<string, PersistableSessionScrollAnchor>,
): void {
  bindLifecycleFlushListeners()
  pendingDirty = true
  if (pendingPersistTimer !== null) {
    clearTimeout(pendingPersistTimer)
  }
  pendingPersistTimer = setTimeout(() => {
    pendingPersistTimer = null
    if (!pendingDirty) return
    pendingDirty = false
    const map = explicitMap ?? activeSourceGetter?.()
    if (!map) return
    writeScrollAnchorsSnapshot(map)
  }, SCROLL_ANCHOR_PERSIST_DEBOUNCE_MS)
}

export function clearPersistedScrollAnchorsStorage(): void {
  cancelPendingScrollAnchorPersist()
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.removeItem(SCROLL_ANCHORS_STORAGE_KEY)
    }
  } catch {
    // Ignore storage errors in restricted environments.
  }
}
