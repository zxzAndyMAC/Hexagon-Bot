// P0-1 + P1-4 + D67: Monotonic, zero-jitter stick-to-bottom scroll hook for streaming chat timelines.
// - Auto-follows streaming output monotonically (no smooth-scroll oscillation) when within `<= thresholdPx` (48px).
// - Immediately detaches on upward wheel/scroll intent (even within the 48px band); NEVER fights the user's scrollbar.
// - `pinToBottom()` force-pins through layout/height jumps when the user sends a long message
//   so the floating "Scroll to bottom" pill never spuriously flashes on send, while yielding
//   immediately on genuine user scroll intent (`cancelPin` / `onWheel`).
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  captureViewportBlockAnchor,
  restoreViewportBlockAnchor,
  type ContentBlockAnchor,
} from '@/lib/liveSettleScrollAnchor'
import {
  cancelPendingScrollAnchorPersist,
  clearPersistedScrollAnchorsStorage,
  flushPersistedScrollAnchorsNow,
  loadPersistedScrollAnchors,
  registerScrollAnchorPersistenceSource,
  schedulePersistScrollAnchors,
} from '@/lib/scrollAnchorPersistence'

export interface StickToBottomResult {
  scrollRef: React.RefObject<HTMLDivElement | null>
  isAtBottom: boolean
  showScrollButton: boolean
  hasNewContent: boolean
  onScroll: () => void
  onWheel: (e: React.WheelEvent<HTMLElement>) => void
  scrollToBottom: () => void
  pinToBottom: () => void
  cancelPin: () => void
  detachForProgrammaticJump: () => void
  syncSettledAnchor: (
    anchor: Partial<SessionScrollAnchor> & { scrollTop: number; isAtBottom: boolean },
  ) => void
}

export type ScrollSyncOutcome = 'clamped' | 'followed' | 'noop'

export interface SessionScrollAnchor {
  scrollTop: number
  isAtBottom: boolean
  topIndex: number | null
  topSeq: number | null
  topSeqOffsetPx?: number | null
  hasNewContent?: boolean
  blockAnchor?: ContentBlockAnchor | null
}

export const SESSION_SCROLL_ANCHOR_LRU_CAP = 64
const NON_VIRT_RESTORE_MAX_MS = 3000
const NON_VIRT_RESTORE_OUTER_MAX_MS = 15_000
const NON_VIRT_STABLE_FRAMES_REQUIRED = 2
const VIRTUALIZED_RESTORE_MAX_MS = 1500

// Bounded 64-slot LRU scroll anchor cache keyed by sessionId (INV-V44-13 + INV-V415-SEC9).
const sessionScrollAnchorById = new Map<string, SessionScrollAnchor>()
let sessionScrollAnchorsHydrated = false

function ensureSessionScrollAnchorsHydrated(): void {
  if (sessionScrollAnchorsHydrated) return
  sessionScrollAnchorsHydrated = true
  registerScrollAnchorPersistenceSource(() => sessionScrollAnchorById)
  const persisted = loadPersistedScrollAnchors()
  for (const [sid, anchor] of persisted.entries()) {
    if (!sessionScrollAnchorById.has(sid)) {
      sessionScrollAnchorById.set(sid, anchor)
    }
  }
  while (sessionScrollAnchorById.size > SESSION_SCROLL_ANCHOR_LRU_CAP) {
    const oldestKey = sessionScrollAnchorById.keys().next().value
    if (oldestKey === undefined) break
    sessionScrollAnchorById.delete(oldestKey)
  }
}

export function getSessionScrollAnchor(sessionId: string | null | undefined): SessionScrollAnchor | null {
  if (!sessionId) return null
  ensureSessionScrollAnchorsHydrated()
  const existing = sessionScrollAnchorById.get(sessionId)
  if (!existing) return null
  // Touch LRU entry.
  sessionScrollAnchorById.delete(sessionId)
  sessionScrollAnchorById.set(sessionId, existing)
  return existing
}

export function recordSessionScrollAnchor(
  sessionId: string | null | undefined,
  patch: Partial<SessionScrollAnchor>,
  opts?: { immediate?: boolean },
): void {
  if (!sessionId) return
  ensureSessionScrollAnchorsHydrated()
  const prev = sessionScrollAnchorById.get(sessionId)
  const nextIsAtBottom = patch.isAtBottom !== undefined ? patch.isAtBottom : (prev?.isAtBottom ?? true)
  const nextScrollTop = patch.scrollTop !== undefined ? Math.max(0, patch.scrollTop) : (prev?.scrollTop ?? 0)
  let next: SessionScrollAnchor
  if (nextIsAtBottom) {
    // V414 §3 strict save invariant: at-bottom state explicitly clears all detached anchors & unread badge.
    next = {
      scrollTop: nextScrollTop,
      isAtBottom: true,
      topIndex: null,
      topSeq: null,
      topSeqOffsetPx: null,
      blockAnchor: null,
      hasNewContent: false,
    }
  } else {
    const nextOffset =
      patch.topSeqOffsetPx !== undefined ? patch.topSeqOffsetPx : prev?.topSeqOffsetPx
    const nextBlockAnchor =
      patch.blockAnchor !== undefined ? patch.blockAnchor : prev?.blockAnchor
    const nextHasNewContent =
      patch.hasNewContent !== undefined ? patch.hasNewContent : prev?.hasNewContent
    next = {
      scrollTop: nextScrollTop,
      isAtBottom: false,
      topIndex: patch.topIndex !== undefined ? patch.topIndex : (prev?.topIndex ?? null),
      topSeq: patch.topSeq !== undefined ? patch.topSeq : (prev?.topSeq ?? null),
      ...(nextOffset != null ? { topSeqOffsetPx: nextOffset } : {}),
      ...(nextBlockAnchor !== undefined ? { blockAnchor: nextBlockAnchor } : {}),
      ...(nextHasNewContent !== undefined ? { hasNewContent: nextHasNewContent } : {}),
    }
  }
  sessionScrollAnchorById.delete(sessionId)
  sessionScrollAnchorById.set(sessionId, next)
  if (sessionScrollAnchorById.size > SESSION_SCROLL_ANCHOR_LRU_CAP) {
    const oldestKey = sessionScrollAnchorById.keys().next().value
    if (oldestKey !== undefined) sessionScrollAnchorById.delete(oldestKey)
  }
  if (opts?.immediate) {
    flushPersistedScrollAnchorsNow(sessionScrollAnchorById)
  } else {
    schedulePersistScrollAnchors(sessionScrollAnchorById)
  }
}

export function deleteSessionScrollAnchor(sessionId: string | null | undefined): void {
  if (!sessionId) return
  ensureSessionScrollAnchorsHydrated()
  if (sessionScrollAnchorById.delete(sessionId)) {
    flushPersistedScrollAnchorsNow(sessionScrollAnchorById)
  }
}

/**
 * Clears ONLY the in-memory scroll anchor Map and resets lazy hydration (NEVER erases localStorage),
 * so `disposeTransport()` preserves warm-restart anchors across sessions/restarts.
 */
export function clearSessionScrollAnchors(): void {
  cancelPendingScrollAnchorPersist()
  sessionScrollAnchorById.clear()
  sessionScrollAnchorsHydrated = false
}

/** Explicitly clears BOTH in-memory anchors AND persisted localStorage anchors (logout / test isolation). */
export function clearPersistedSessionScrollAnchors(): void {
  sessionScrollAnchorById.clear()
  sessionScrollAnchorsHydrated = false
  clearPersistedScrollAnchorsStorage()
}

export function getSessionScrollAnchorCount(): number {
  ensureSessionScrollAnchorsHydrated()
  return sessionScrollAnchorById.size
}

// Tracks forward-follow `el.scrollTop = el.scrollHeight` writes that were NOT synchronously clamped
// by a non-clamping mock DOM (e.g. HappyDOM). Always empty in real browsers / WKWebView because
// native `scrollTop` clamps to `maxScrollTop` synchronously on assignment.
const unclampedForwardHeight = new WeakMap<HTMLElement, number>()

// V413 §4 (INV-V413-SEC4-02): Tracks programmatic live->persisted block-anchor `scrollTop` writes
// so `onScroll` does not misinterpret anchor compensation as user scroll-to-bottom.
const programmaticAnchorScrollTop = new WeakMap<HTMLElement, number>()

export function recordProgrammaticAnchorScrollTop(
  el: HTMLElement | null | undefined,
  scrollTop: number,
): void {
  if (el) programmaticAnchorScrollTop.set(el, scrollTop)
}

export function clearUnclampedForwardHeight(el: HTMLElement | null | undefined): void {
  if (el) unclampedForwardHeight.delete(el)
}

function isVirtualizedScrollContainer(el: HTMLElement | null): boolean {
  return Boolean(el?.querySelector('[data-virtualized="true"]'))
}

export interface VirtualizedTopAnchor {
  topIndex: number
  topSeq: number | null
  topSeqOffsetPx: number
}

/**
 * Returns true when `el` has real stacked DOM geometry across mounted Virtuoso `[data-index]` rows
 * (preserving 100% compatibility with flat-mock jsdom/HappyDOM tests where all items share the same `top`).
 */
export function hasRealVirtualizedItemGeometry(el: HTMLElement | null | undefined): boolean {
  if (!el) return false
  const scrollerRect = el.getBoundingClientRect()
  if (scrollerRect.height <= 0) return false
  const items = el.querySelectorAll<HTMLElement>('[data-index]')
  if (items.length < 2) return false
  const firstRect = items[0].getBoundingClientRect()
  const secondRect = items[1].getBoundingClientRect()
  return Math.abs(secondRect.top - firstRect.top) > 0.5
}

/**
 * Scans mounted `[data-index]` rows inside a virtualized scroller for the first item intersecting
 * the viewport top (`itemRect.bottom > scrollerRect.top + 1`), returning its index, `data-row-seq`,
 * and exact pixel offset relative to `scrollerRect.top` (immune to `increaseViewportBy.top` overscan).
 */
export function captureVirtualizedTopAnchor(
  el: HTMLElement | null | undefined,
): VirtualizedTopAnchor | null {
  if (!el || !hasRealVirtualizedItemGeometry(el)) return null
  const scrollerRect = el.getBoundingClientRect()
  const items = el.querySelectorAll<HTMLElement>('[data-index]')
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i]
    const rawIdx = item.getAttribute('data-index')
    const topIndex = rawIdx != null ? Number(rawIdx) : Number.NaN
    if (!Number.isFinite(topIndex)) continue
    const itemRect = item.getBoundingClientRect()
    if (itemRect.height <= 0 && itemRect.top === 0 && itemRect.bottom === 0) continue
    if (itemRect.bottom > scrollerRect.top + 1 && itemRect.top < scrollerRect.bottom) {
      const rowSeqNode = item.querySelector<HTMLElement>('[data-row-seq]')
      const fallbackSeqNode = rowSeqNode
        ? null
        : item.querySelector<HTMLElement>('[data-message-seq], [data-entry-seq]')
      const rawSeq =
        rowSeqNode?.getAttribute('data-row-seq') ??
        fallbackSeqNode?.getAttribute('data-message-seq') ??
        fallbackSeqNode?.getAttribute('data-entry-seq')
      const parsedSeq = rawSeq != null ? Number(rawSeq) : Number.NaN
      const topSeq = Number.isFinite(parsedSeq) ? parsedSeq : null
      const topSeqOffsetPx = Math.round(itemRect.top - scrollerRect.top)
      return { topIndex, topSeq, topSeqOffsetPx }
    }
  }
  return null
}

export function captureNonVirtualizedTopSeq(el: HTMLElement): {
  topSeq: number | null
  topSeqOffsetPx: number | null
} {
  const nodes = el.querySelectorAll<HTMLElement>('[data-message-seq], [data-entry-seq]')
  if (nodes.length === 0) return { topSeq: null, topSeqOffsetPx: null }
  const scrollerRect = el.getBoundingClientRect()
  const hasLayoutRects = scrollerRect.height > 0
  for (let i = 0; i < nodes.length; i += 1) {
    const node = nodes[i]
    const raw = node.getAttribute('data-message-seq') ?? node.getAttribute('data-entry-seq')
    const seq = raw != null ? Number(raw) : Number.NaN
    if (!Number.isFinite(seq)) continue
    if (hasLayoutRects) {
      const rect = node.getBoundingClientRect()
      if (rect.height === 0 && rect.top === 0 && rect.bottom === 0) continue
      if (rect.bottom > scrollerRect.top + 1) {
        return { topSeq: seq, topSeqOffsetPx: Math.round(rect.top - scrollerRect.top) }
      }
    } else if (node.offsetHeight > 0 && node.offsetTop + node.offsetHeight > el.scrollTop + 1) {
      return { topSeq: seq, topSeqOffsetPx: Math.round(node.offsetTop - el.scrollTop) }
    }
  }
  return { topSeq: null, topSeqOffsetPx: null }
}

/**
 * Bidirectional layout scroll sync (INV-V38-D10):
 * - Rule 1 (Unconditional physical clamp): if `scrollTop > maxScrollTop + 1` (blank-space overshoot),
 *   clamp immediately regardless of `followBottom`.
 * - Rule 2 (Pinned bottom follow): if `followBottom` and `maxScrollTop - scrollTop > 1`, advance to bottom.
 * - Rule 3 (User scrolled-up preservation): if `!followBottom` and in-bounds, perform 0 writes to `scrollTop`.
 */
export function syncScrollBottomOnLayout(el: HTMLElement, followBottom: boolean): ScrollSyncOutcome {
  const maxScrollTop = Math.max(0, el.scrollHeight - el.clientHeight)
  const mockH = unclampedForwardHeight.get(el)
  if (mockH !== undefined && el.scrollTop === mockH && el.scrollHeight >= mockH) {
    if (el.scrollHeight > mockH && followBottom) {
      el.scrollTop = el.scrollHeight
      if (el.scrollTop > maxScrollTop + 1) {
        unclampedForwardHeight.set(el, el.scrollHeight)
      } else {
        unclampedForwardHeight.delete(el)
      }
      return 'followed'
    }
    return 'noop'
  }
  unclampedForwardHeight.delete(el)
  if (el.scrollTop > maxScrollTop + 1) {
    el.scrollTop = maxScrollTop
    return 'clamped'
  }
  if (followBottom && maxScrollTop - el.scrollTop > 1) {
    el.scrollTop = el.scrollHeight
    if (el.scrollTop > maxScrollTop + 1) {
      unclampedForwardHeight.set(el, el.scrollHeight)
    }
    return 'followed'
  }
  return 'noop'
}

export function useStickToBottom(
  deps: readonly unknown[],
  thresholdPx = 48,
  resetKey?: unknown,
  suppressAutoBottom = false,
  awaitingLiveHydration = false,
): StickToBottomResult {
  const [initialAnchor] = useState<SessionScrollAnchor | null>(() =>
    typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null,
  )
  const initialScrolledUp = Boolean(initialAnchor && !initialAnchor.isAtBottom)
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const isAtBottomRef = useRef(!suppressAutoBottom && !initialScrolledUp)
  const userScrolledUpRef = useRef(suppressAutoBottom || initialScrolledUp)
  const suppressAutoBottomRef = useRef(suppressAutoBottom)
  const awaitingLiveHydrationRef = useRef(awaitingLiveHydration)
  const userInteractedSinceMountRef = useRef(false)
  const wasNonScrollableSinceMountRef = useRef(false)
  const awaitingLiveHydrationTimedOutRef = useRef(false)
  const programmaticJumpActiveRef = useRef(suppressAutoBottom)
  const prevScrollTopRef = useRef(initialAnchor?.scrollTop ?? 0)
  const prevTopIndexRef = useRef<number | null>(initialAnchor?.topIndex ?? null)
  const prevTopSeqRef = useRef<number | null>(initialAnchor?.topSeq ?? null)
  const prevTopSeqOffsetPxRef = useRef<number | null>(initialAnchor?.topSeqOffsetPx ?? null)
  const prevBlockAnchorRef = useRef<ContentBlockAnchor | null>(initialAnchor?.blockAnchor ?? null)
  const prevWasVirtualizedRef = useRef(false)
  const didMountRef = useRef(false)
  const programmaticClampTopRef = useRef<number | null>(null)
  const programmaticFollowTopRef = useRef<number | null>(null)
  const wheelDetachGuardRef = useRef<number>(0)
  const programmaticRestoreTopRef = useRef<number | null>(null)
  const restoreActiveRef = useRef(false)
  const virtualizedRestoreActiveRef = useRef(false)
  const pendingRestoreAnchorRef = useRef<SessionScrollAnchor | null>(null)
  const restoreExpectedKeyRef = useRef<unknown>(resetKey)
  const restoreStartedAtRef = useRef<number>(0)
  const restoreLeftParkedRef = useRef<boolean>(false)
  const restoreStableFramesRef = useRef<number>(0)
  const restoreLastHeightRef = useRef<number>(0)
  const restoreRafRef = useRef<number | null>(null)
  const restoreTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const restoreOuterTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pinnedPendingRef = useRef(false)
  const pinTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const rafRef = useRef<number | null>(null)
  const clampRafRef = useRef<number | null>(null)
  const captureRafRef = useRef<number | null>(null)
  const prevDepSigRef = useRef<string>('')
  const prevResetKeyRef = useRef<unknown>(resetKey)
  const lastObservedScrollHeightRef = useRef<number>(0)
  const lastObservedClientHeightRef = useRef<number>(0)
  const initialHasNew = Boolean(!suppressAutoBottom && initialScrolledUp && initialAnchor?.hasNewContent)
  const hasNewContentRef = useRef(initialHasNew)
  const [isAtBottom, setIsAtBottom] = useState(() => !suppressAutoBottom && !initialScrolledUp)
  const [hasNewContent, setHasNewContent] = useState(initialHasNew)
  const [syncedResetKey, setSyncedResetKey] = useState<unknown>(resetKey)
  const [syncedSuppressAutoBottom, setSyncedSuppressAutoBottom] = useState(suppressAutoBottom)
  let effectiveIsAtBottom = isAtBottom
  let effectiveHasNewContent = hasNewContent
  if (!Object.is(syncedResetKey, resetKey)) {
    setSyncedResetKey(resetKey)
    const nextSaved = typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null
    const nextAtBottom = !suppressAutoBottom && !(nextSaved && !nextSaved.isAtBottom)
    const nextHasNew = Boolean(!nextAtBottom && nextSaved?.hasNewContent)
    effectiveIsAtBottom = nextAtBottom
    effectiveHasNewContent = nextHasNew
    setIsAtBottom(nextAtBottom)
    setHasNewContent(nextHasNew)
  }
  if (syncedSuppressAutoBottom !== suppressAutoBottom) {
    setSyncedSuppressAutoBottom(suppressAutoBottom)
    if (suppressAutoBottom) {
      effectiveIsAtBottom = false
      setIsAtBottom(false)
    }
  }

  useLayoutEffect(() => {
    awaitingLiveHydrationRef.current = awaitingLiveHydration
  }, [awaitingLiveHydration])

  useLayoutEffect(() => {
    suppressAutoBottomRef.current = suppressAutoBottom
    if (suppressAutoBottom) {
      programmaticJumpActiveRef.current = true
      pinnedPendingRef.current = false
      userScrolledUpRef.current = true
      isAtBottomRef.current = false
    }
  }, [suppressAutoBottom])

  const checkNearBottom = useCallback(
    (el: HTMLElement): boolean => {
      const distance = el.scrollHeight - el.scrollTop - el.clientHeight
      return distance <= thresholdPx
    },
    [thresholdPx],
  )

  const syncUiFromRefs = useCallback(() => {
    setIsAtBottom(isAtBottomRef.current)
    setHasNewContent(hasNewContentRef.current)
  }, [])

  const reconcileDetachedUiState = useCallback(
    (el: HTMLElement | null) => {
      if (!userScrolledUpRef.current || isAtBottomRef.current) return
      if (!el || el.scrollHeight <= el.clientHeight + 1 || !checkNearBottom(el)) {
        setIsAtBottom(false)
      }
    },
    [checkNearBottom],
  )

  const cancelClampRaf = useCallback(() => {
    if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(clampRafRef.current)
      clampRafRef.current = null
    }
  }, [])

  const cancelCaptureRaf = useCallback(() => {
    if (captureRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(captureRafRef.current)
      captureRafRef.current = null
    }
  }, [])

  const cancelRestoreStabilize = useCallback(() => {
    restoreActiveRef.current = false
    virtualizedRestoreActiveRef.current = false
    pendingRestoreAnchorRef.current = null
    restoreLeftParkedRef.current = false
    restoreStartedAtRef.current = 0
    restoreStableFramesRef.current = 0
    programmaticRestoreTopRef.current = null
    if (restoreRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(restoreRafRef.current)
      restoreRafRef.current = null
    }
    if (restoreTimerRef.current !== null) {
      clearTimeout(restoreTimerRef.current)
      restoreTimerRef.current = null
    }
    if (restoreOuterTimerRef.current !== null) {
      clearTimeout(restoreOuterTimerRef.current)
      restoreOuterTimerRef.current = null
    }
  }, [])

  const startVirtualizedRestoreGuard = useCallback(
    (expectedResetKey: unknown) => {
      cancelRestoreStabilize()
      restoreActiveRef.current = true
      virtualizedRestoreActiveRef.current = true
      restoreTimerRef.current = setTimeout(() => {
        if (Object.is(prevResetKeyRef.current, expectedResetKey)) {
          cancelRestoreStabilize()
          reconcileDetachedUiState(scrollRef.current)
        }
      }, VIRTUALIZED_RESTORE_MAX_MS)
    },
    [cancelRestoreStabilize, reconcileDetachedUiState],
  )

  const applyNonVirtualizedAnchor = useCallback(
    (
      target: HTMLElement,
      anchor: SessionScrollAnchor,
    ): { phase: 'parked' | 'restoring' | 'matched'; driftPx: number } => {
      // Phase A (Height Gate): when a measured container has not yet populated scrollable content,
      // park without burning rAF frames or clobbering prevScrollTopRef.
      const hasMeasuredViewport = target.clientHeight > 0 || target.scrollHeight > 0
      if (hasMeasuredViewport && target.scrollHeight <= target.clientHeight + 1 && anchor.scrollTop > 0) {
        return { phase: 'parked', driftPx: Number.POSITIVE_INFINITY }
      }
      // Phase B priority 1: blockAnchor (seq -> turnId bridge for background live settle).
      if (anchor.blockAnchor) {
        const blockRes = restoreViewportBlockAnchor(target, anchor.blockAnchor, { minDeltaPx: 0.5 })
        if (blockRes.targetFound) {
          programmaticRestoreTopRef.current = target.scrollTop
          if (target.scrollTop > 0 || anchor.scrollTop <= 0) {
            prevScrollTopRef.current = target.scrollTop
          }
          prevBlockAnchorRef.current = anchor.blockAnchor
          if (anchor.topSeq !== undefined) prevTopSeqRef.current = anchor.topSeq
          if (anchor.topSeqOffsetPx !== undefined) prevTopSeqOffsetPxRef.current = anchor.topSeqOffsetPx ?? null
          return {
            phase: blockRes.driftPx <= 2 ? 'matched' : 'restoring',
            driftPx: blockRes.driftPx,
          }
        }
      }
      // Phase B priority 2: topSeq.
      const isNodeFullTextPending = (el: HTMLElement | null): boolean =>
        Boolean(
          el &&
            (el.getAttribute('data-full-text-pending') === 'true' ||
              el.closest('[data-full-text-pending="true"]') !== null),
        )
      const targetSeq = anchor.topSeq ?? anchor.blockAnchor?.seq ?? null
      const pendingNode =
        targetSeq != null
          ? target.querySelector<HTMLElement>(
              `[data-row-seq="${targetSeq}"][data-full-text-pending="true"], [data-entry-seq="${targetSeq}"][data-full-text-pending="true"]`,
            )
          : null
      const fullTextPending =
        pendingNode !== null || Boolean(target.querySelector('[data-full-text-pending="true"]'))
      if (anchor.topSeq != null) {
        const node =
          target.querySelector<HTMLElement>(`[data-message-seq="${anchor.topSeq}"]`) ??
          target.querySelector<HTMLElement>(`[data-entry-seq="${anchor.topSeq}"]`)
        if (node) {
          const nodePending = fullTextPending || isNodeFullTextPending(node)
          const sRect = target.getBoundingClientRect()
          const nRect = node.getBoundingClientRect()
          if (sRect.height > 0 && (nRect.height > 0 || nRect.top !== 0)) {
            const desiredOffset = anchor.topSeqOffsetPx ?? 0
            const delta = nRect.top - sRect.top - desiredOffset
            const maxTop = Math.max(0, target.scrollHeight - target.clientHeight)
            const rawNext = Math.max(0, target.scrollTop + delta)
            const nextTop = maxTop > 0 ? Math.min(rawNext, maxTop) : rawNext
            if (Math.abs(target.scrollTop - nextTop) > 0.5) {
              target.scrollTop = nextTop
            }
            programmaticRestoreTopRef.current = target.scrollTop
            if (target.scrollTop > 0 || nextTop <= 0) {
              prevScrollTopRef.current = target.scrollTop
            }
            prevTopSeqRef.current = anchor.topSeq
            prevTopSeqOffsetPxRef.current = anchor.topSeqOffsetPx ?? null
            const drift = Math.abs(rawNext - target.scrollTop)
            return {
              phase: !nodePending && drift <= 2 ? 'matched' : 'restoring',
              driftPx: nodePending ? Math.max(drift, 3) : drift,
            }
          }
          if (node.offsetHeight > 0) {
            const desiredOffset = anchor.topSeqOffsetPx ?? 0
            const maxTop = Math.max(0, target.scrollHeight - target.clientHeight)
            const rawNext = Math.max(0, node.offsetTop - desiredOffset)
            const nextTop = maxTop > 0 ? Math.min(rawNext, maxTop) : rawNext
            target.scrollTop = nextTop
            programmaticRestoreTopRef.current = target.scrollTop
            if (target.scrollTop > 0 || nextTop <= 0) {
              prevScrollTopRef.current = target.scrollTop
            }
            prevTopSeqRef.current = anchor.topSeq
            prevTopSeqOffsetPxRef.current = anchor.topSeqOffsetPx ?? null
            const drift = Math.abs(rawNext - target.scrollTop)
            return {
              phase: !nodePending && drift <= 2 ? 'matched' : 'restoring',
              driftPx: nodePending ? Math.max(drift, 3) : drift,
            }
          }
        }
      }
      // Phase B priority 3: scrollTop fallback.
      const maxTop = Math.max(0, target.scrollHeight - target.clientHeight)
      const nextTop = maxTop > 0 ? Math.min(anchor.scrollTop, maxTop) : anchor.scrollTop
      target.scrollTop = nextTop
      programmaticRestoreTopRef.current = target.scrollTop
      if (target.scrollTop > 0 || nextTop <= 0) {
        prevScrollTopRef.current = target.scrollTop
      }
      prevTopSeqRef.current = anchor.topSeq
      prevTopSeqOffsetPxRef.current = anchor.topSeqOffsetPx ?? null
      const drift = Math.abs(anchor.scrollTop - target.scrollTop)
      // If content is still hydrating (Phase-1 < anchor.scrollTop or pending full-text), stay in restoring phase.
      if (fullTextPending) {
        return { phase: 'restoring', driftPx: Math.max(drift, 3) }
      }
      if (anchor.scrollTop > 0 && maxTop > 0 && maxTop + 2 < anchor.scrollTop) {
        return { phase: 'restoring', driftPx: anchor.scrollTop - maxTop }
      }
      return { phase: drift <= 2 ? 'matched' : 'restoring', driftPx: drift }
    },
    [],
  )

  const finalizeTimedOutNonVirtRestore = useCallback(
    (expectedResetKey: unknown) => {
      if (!restoreActiveRef.current || !Object.is(prevResetKeyRef.current, expectedResetKey)) return
      const curEl = scrollRef.current
      if (awaitingLiveHydrationRef.current) {
        awaitingLiveHydrationTimedOutRef.current = true
      } else if (curEl && !isVirtualizedScrollContainer(curEl) && curEl.scrollHeight > curEl.clientHeight + 1) {
        const settledSeq = captureNonVirtualizedTopSeq(curEl)
        const settledBlock = captureViewportBlockAnchor(curEl)
        prevScrollTopRef.current = curEl.scrollTop
        prevTopIndexRef.current = null
        prevTopSeqRef.current = settledSeq.topSeq
        prevTopSeqOffsetPxRef.current = settledSeq.topSeqOffsetPx
        prevBlockAnchorRef.current = settledBlock
        lastObservedScrollHeightRef.current = curEl.scrollHeight
        lastObservedClientHeightRef.current = curEl.clientHeight
      }
      cancelRestoreStabilize()
      reconcileDetachedUiState(curEl)
    },
    [cancelRestoreStabilize, reconcileDetachedUiState],
  )

  const driveNonVirtualizedRestore = useCallback(
    function driveRestore(fromRaf: boolean) {
      const anchor = pendingRestoreAnchorRef.current
      const expectedKey = restoreExpectedKeyRef.current
      if (
        !restoreActiveRef.current ||
        virtualizedRestoreActiveRef.current ||
        !anchor ||
        !Object.is(prevResetKeyRef.current, expectedKey)
      ) {
        cancelRestoreStabilize()
        return
      }
      const curEl = scrollRef.current
      if (!curEl || isVirtualizedScrollContainer(curEl)) {
        cancelRestoreStabilize()
        return
      }
      if (
        restoreLeftParkedRef.current &&
        restoreStartedAtRef.current > 0 &&
        Date.now() - restoreStartedAtRef.current >= NON_VIRT_RESTORE_MAX_MS
      ) {
        finalizeTimedOutNonVirtRestore(expectedKey)
        return
      }
      const res = applyNonVirtualizedAnchor(curEl, anchor)
      const curHeight = curEl.scrollHeight
      lastObservedScrollHeightRef.current = curHeight
      lastObservedClientHeightRef.current = curEl.clientHeight
      if (res.phase === 'parked') {
        wasNonScrollableSinceMountRef.current = true
        restoreStableFramesRef.current = 0
        restoreLastHeightRef.current = curHeight
        return
      }
      // V415 §9: Start the 3000ms stabilize timer ONLY AFTER first leaving 'parked'.
      if (!restoreLeftParkedRef.current) {
        restoreLeftParkedRef.current = true
        restoreStartedAtRef.current = Date.now()
        if (restoreTimerRef.current !== null) {
          clearTimeout(restoreTimerRef.current)
        }
        restoreTimerRef.current = setTimeout(() => {
          finalizeTimedOutNonVirtRestore(expectedKey)
        }, NON_VIRT_RESTORE_MAX_MS)
      }
      if (res.phase === 'matched') {
        if (fromRaf && curHeight === restoreLastHeightRef.current && res.driftPx <= 2) {
          restoreStableFramesRef.current += 1
        } else {
          restoreStableFramesRef.current = fromRaf ? 1 : 0
        }
        restoreLastHeightRef.current = curHeight
        if (restoreStableFramesRef.current >= NON_VIRT_STABLE_FRAMES_REQUIRED) {
          // Phase C exit: 2 consecutive stable frames within <= 2px -> sync prev*Ref cleanly.
          const settledSeq = captureNonVirtualizedTopSeq(curEl)
          const settledBlock = captureViewportBlockAnchor(curEl)
          prevScrollTopRef.current = curEl.scrollTop
          prevTopIndexRef.current = null
          prevTopSeqRef.current = settledSeq.topSeq
          prevTopSeqOffsetPxRef.current = settledSeq.topSeqOffsetPx
          prevBlockAnchorRef.current = settledBlock
          cancelRestoreStabilize()
          reconcileDetachedUiState(curEl)
          return
        }
      } else {
        restoreStableFramesRef.current = 0
        restoreLastHeightRef.current = curHeight
      }
      if (typeof requestAnimationFrame !== 'function') {
        if (res.phase === 'matched') {
          cancelRestoreStabilize()
          reconcileDetachedUiState(curEl)
        }
        return
      }
      if (restoreRafRef.current === null) {
        restoreRafRef.current = requestAnimationFrame(() => {
          restoreRafRef.current = null
          driveRestore(true)
        })
      }
    },
    [
      applyNonVirtualizedAnchor,
      cancelRestoreStabilize,
      finalizeTimedOutNonVirtRestore,
      reconcileDetachedUiState,
    ],
  )

  const startRestoreStabilize = useCallback(
    (anchor: SessionScrollAnchor, expectedResetKey: unknown) => {
      cancelRestoreStabilize()
      const initialEl = scrollRef.current
      if (!initialEl || isVirtualizedScrollContainer(initialEl)) return
      restoreActiveRef.current = true
      pendingRestoreAnchorRef.current = anchor
      restoreExpectedKeyRef.current = expectedResetKey
      restoreLeftParkedRef.current = false
      restoreStartedAtRef.current = 0
      restoreStableFramesRef.current = 0
      restoreLastHeightRef.current = initialEl.scrollHeight
      // Outer 15s hard cap in case session never leaves 'parked'.
      restoreOuterTimerRef.current = setTimeout(() => {
        finalizeTimedOutNonVirtRestore(expectedResetKey)
      }, NON_VIRT_RESTORE_OUTER_MAX_MS)
      driveNonVirtualizedRestore(false)
    },
    [cancelRestoreStabilize, driveNonVirtualizedRestore, finalizeTimedOutNonVirtRestore],
  )

  const maybeRearmDelayedHydrationRestore = useCallback(
    (scroller: HTMLElement): boolean => {
      if (
        restoreActiveRef.current ||
        virtualizedRestoreActiveRef.current ||
        suppressAutoBottomRef.current ||
        programmaticJumpActiveRef.current ||
        userInteractedSinceMountRef.current ||
        !userScrolledUpRef.current ||
        isVirtualizedScrollContainer(scroller)
      ) {
        return false
      }
      const key = prevResetKeyRef.current
      if (typeof key !== 'string' || !key) return false
      const hasMeasuredViewport = scroller.clientHeight > 0 || scroller.scrollHeight > 0
      const isNowScrollable = hasMeasuredViewport && scroller.scrollHeight > scroller.clientHeight + 1
      if (!isNowScrollable) {
        if (hasMeasuredViewport) wasNonScrollableSinceMountRef.current = true
        return false
      }
      const transitionedToScrollable = wasNonScrollableSinceMountRef.current
      const hydratedAfterAwaitingLive =
        awaitingLiveHydrationTimedOutRef.current && !awaitingLiveHydrationRef.current
      if (!transitionedToScrollable && !hydratedAfterAwaitingLive) return false
      if (!hydratedAfterAwaitingLive && scroller.scrollTop > 1) return false
      const savedAnchor = getSessionScrollAnchor(key)
      if (!savedAnchor || savedAnchor.isAtBottom) return false
      if (savedAnchor.scrollTop <= 0 && !savedAnchor.blockAnchor) return false
      wasNonScrollableSinceMountRef.current = false
      awaitingLiveHydrationTimedOutRef.current = false
      isAtBottomRef.current = false
      const savedHasNew = Boolean(savedAnchor.hasNewContent)
      hasNewContentRef.current = savedHasNew
      setIsAtBottom(false)
      setHasNewContent(savedHasNew)
      startRestoreStabilize(savedAnchor, key)
      return true
    },
    [startRestoreStabilize],
  )

  const syncSettledAnchor = useCallback(
    (anchor: Partial<SessionScrollAnchor> & { scrollTop: number; isAtBottom: boolean }) => {
      const key = prevResetKeyRef.current
      const el = scrollRef.current
      if (anchor.isAtBottom) {
        prevScrollTopRef.current = Math.max(0, anchor.scrollTop)
        prevTopIndexRef.current = null
        prevTopSeqRef.current = null
        prevTopSeqOffsetPxRef.current = null
        prevBlockAnchorRef.current = null
        hasNewContentRef.current = false
        setHasNewContent(false)
      } else {
        prevScrollTopRef.current = Math.max(0, anchor.scrollTop)
        if (anchor.topIndex !== undefined) prevTopIndexRef.current = anchor.topIndex
        if (anchor.topSeq !== undefined) prevTopSeqRef.current = anchor.topSeq
        if (anchor.topSeqOffsetPx !== undefined) prevTopSeqOffsetPxRef.current = anchor.topSeqOffsetPx ?? null
        if (anchor.blockAnchor !== undefined) prevBlockAnchorRef.current = anchor.blockAnchor ?? null
      }
      if (el) {
        lastObservedScrollHeightRef.current = el.scrollHeight
      }
      if (typeof key === 'string' && key) {
        recordSessionScrollAnchor(
          key,
          {
            scrollTop: anchor.scrollTop,
            isAtBottom: anchor.isAtBottom,
            topIndex: anchor.isAtBottom ? null : (anchor.topIndex ?? null),
            topSeq: anchor.isAtBottom ? null : (anchor.topSeq ?? null),
            topSeqOffsetPx: anchor.isAtBottom ? null : (anchor.topSeqOffsetPx ?? null),
            blockAnchor: anchor.isAtBottom ? null : (anchor.blockAnchor ?? null),
            hasNewContent: anchor.isAtBottom ? false : (anchor.hasNewContent ?? hasNewContentRef.current),
          },
          { immediate: true },
        )
      }
    },
    [],
  )

  const scheduleFollowUpClamp = useCallback(() => {
    if (typeof requestAnimationFrame !== 'function') return
    cancelClampRaf()
    clampRafRef.current = requestAnimationFrame(() => {
      clampRafRef.current = null
      const target = scrollRef.current
      if (!target || virtualizedRestoreActiveRef.current) return
      clearUnclampedForwardHeight(target)
      const follow =
        (isAtBottomRef.current || pinnedPendingRef.current) &&
        !userScrolledUpRef.current &&
        !suppressAutoBottomRef.current &&
        !programmaticJumpActiveRef.current
      const outcome = syncScrollBottomOnLayout(target, follow)
      if (outcome === 'clamped' && userScrolledUpRef.current) {
        programmaticClampTopRef.current = target.scrollTop
      } else if (outcome === 'followed') {
        programmaticFollowTopRef.current = target.scrollTop
      }
      if (outcome !== 'noop') {
        prevScrollTopRef.current = target.scrollTop
      }
      lastObservedScrollHeightRef.current = target.scrollHeight
    })
  }, [cancelClampRaf])

  const cancelPin = useCallback(() => {
    pinnedPendingRef.current = false
    if (pinTimerRef.current) {
      clearTimeout(pinTimerRef.current)
      pinTimerRef.current = null
    }
    if (rafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(rafRef.current)
      rafRef.current = null
    }
  }, [])

  const detachForProgrammaticJump = useCallback(() => {
    cancelPin()
    cancelClampRaf()
    cancelRestoreStabilize()
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = true
    userScrolledUpRef.current = true
    isAtBottomRef.current = false
    setIsAtBottom(false)
    clearUnclampedForwardHeight(scrollRef.current)
  }, [cancelPin, cancelClampRaf, cancelRestoreStabilize])

  const onWheel = useCallback(
    (e: React.WheelEvent<HTMLElement>) => {
      userInteractedSinceMountRef.current = true
      wasNonScrollableSinceMountRef.current = false
      awaitingLiveHydrationTimedOutRef.current = false
      cancelPin()
      cancelClampRaf()
      cancelRestoreStabilize()
      programmaticJumpActiveRef.current = false
      programmaticClampTopRef.current = null
      const el = scrollRef.current
      clearUnclampedForwardHeight(el)
      if (e.deltaY > 0) {
        wheelDetachGuardRef.current = 0
      }
      if (e.deltaY < 0 && el && el.scrollHeight > el.clientHeight + 1) {
        wheelDetachGuardRef.current = Date.now() + 250
        prevScrollTopRef.current = el.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
        if (typeof resetKey === 'string' && resetKey) {
          const virtualized = isVirtualizedScrollContainer(el)
          prevWasVirtualizedRef.current = virtualized
          if (!virtualized) {
            const captured = captureNonVirtualizedTopSeq(el)
            const capturedBlock = captureViewportBlockAnchor(el)
            prevTopIndexRef.current = null
            prevTopSeqRef.current = captured.topSeq
            prevTopSeqOffsetPxRef.current = captured.topSeqOffsetPx
            prevBlockAnchorRef.current = capturedBlock
            recordSessionScrollAnchor(resetKey, {
              scrollTop: el.scrollTop,
              isAtBottom: false,
              topIndex: null,
              topSeq: captured.topSeq,
              topSeqOffsetPx: captured.topSeqOffsetPx,
              blockAnchor: capturedBlock,
              hasNewContent: hasNewContentRef.current,
            })
          } else {
            const captured = captureVirtualizedTopAnchor(el)
            if (captured) {
              prevTopIndexRef.current = captured.topIndex
              prevTopSeqRef.current = captured.topSeq
              prevTopSeqOffsetPxRef.current = captured.topSeqOffsetPx
              recordSessionScrollAnchor(resetKey, {
                scrollTop: el.scrollTop,
                isAtBottom: false,
                topIndex: captured.topIndex,
                topSeq: captured.topSeq,
                topSeqOffsetPx: captured.topSeqOffsetPx,
              })
            } else {
              prevTopIndexRef.current = null
              prevTopSeqRef.current = null
              prevTopSeqOffsetPxRef.current = null
              recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: false })
            }
          }
        }
      }
    },
    [cancelPin, cancelClampRaf, cancelRestoreStabilize, resetKey],
  )

  const onScroll = useCallback(() => {
    if (virtualizedRestoreActiveRef.current || restoreActiveRef.current) return
    const el = scrollRef.current
    if (!el) return
    const anchorTop = programmaticAnchorScrollTop.get(el)
    if (anchorTop !== undefined) {
      programmaticAnchorScrollTop.delete(el)
      if (userScrolledUpRef.current && Math.abs(el.scrollTop - anchorTop) <= 2) {
        prevScrollTopRef.current = el.scrollTop
        return
      }
    }
    if (programmaticClampTopRef.current !== null) {
      const clampedTop = programmaticClampTopRef.current
      programmaticClampTopRef.current = null
      if (userScrolledUpRef.current && Math.abs(el.scrollTop - clampedTop) <= 1) {
        prevScrollTopRef.current = el.scrollTop
        return
      }
    }
    if (programmaticFollowTopRef.current !== null) {
      const followTop = programmaticFollowTopRef.current
      programmaticFollowTopRef.current = null
      if (userScrolledUpRef.current && Math.abs(el.scrollTop - followTop) <= 2) {
        prevScrollTopRef.current = el.scrollTop
        return
      }
    }
    if (pinnedPendingRef.current) {
      const outcome = syncScrollBottomOnLayout(el, true)
      if (outcome === 'clamped') scheduleFollowUpClamp()
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
      setIsAtBottom(true)
      setHasNewContent(false)
      return
    }
    clearUnclampedForwardHeight(el)
    const virtualized = isVirtualizedScrollContainer(el)
    prevWasVirtualizedRef.current = virtualized
    if (el.scrollHeight > el.clientHeight + 1) {
      userInteractedSinceMountRef.current = true
      wasNonScrollableSinceMountRef.current = false
      awaitingLiveHydrationTimedOutRef.current = false
    }
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight
    if (programmaticJumpActiveRef.current || suppressAutoBottomRef.current) {
      const near = checkNearBottom(el)
      isAtBottomRef.current = near
      setIsAtBottom(near)
      prevScrollTopRef.current = el.scrollTop
      return
    }
    const captureAndRecord = (atBottom: boolean) => {
      if (typeof resetKey !== 'string' || !resetKey) return
      if (atBottom) {
        prevTopIndexRef.current = null
        prevTopSeqRef.current = null
        prevTopSeqOffsetPxRef.current = null
        prevBlockAnchorRef.current = null
        hasNewContentRef.current = false
        recordSessionScrollAnchor(resetKey, {
          scrollTop: el.scrollTop,
          isAtBottom: true,
          topIndex: null,
          topSeq: null,
          topSeqOffsetPx: null,
          blockAnchor: null,
          hasNewContent: false,
        })
        return
      }
      if (!virtualized) {
        const captured = captureNonVirtualizedTopSeq(el)
        const capturedBlock = captureViewportBlockAnchor(el)
        prevTopIndexRef.current = null
        prevTopSeqRef.current = captured.topSeq
        prevTopSeqOffsetPxRef.current = captured.topSeqOffsetPx
        prevBlockAnchorRef.current = capturedBlock
        recordSessionScrollAnchor(resetKey, {
          scrollTop: el.scrollTop,
          isAtBottom: false,
          topIndex: null,
          topSeq: captured.topSeq,
          topSeqOffsetPx: captured.topSeqOffsetPx,
          blockAnchor: capturedBlock,
          hasNewContent: hasNewContentRef.current,
        })
      } else {
        const captured = captureVirtualizedTopAnchor(el)
        if (captured) {
          prevTopIndexRef.current = captured.topIndex
          prevTopSeqRef.current = captured.topSeq
          prevTopSeqOffsetPxRef.current = captured.topSeqOffsetPx
          recordSessionScrollAnchor(resetKey, {
            scrollTop: el.scrollTop,
            isAtBottom: atBottom,
            topIndex: captured.topIndex,
            topSeq: captured.topSeq,
            topSeqOffsetPx: captured.topSeqOffsetPx,
          })
        } else {
          prevTopIndexRef.current = null
          prevTopSeqRef.current = null
          prevTopSeqOffsetPxRef.current = null
          recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: atBottom })
        }
        // Schedule post-commit capture so fast scrolls or Virtuoso paddingTop updates record settled DOM geometry.
        if (typeof requestAnimationFrame === 'function' && hasRealVirtualizedItemGeometry(el)) {
          cancelCaptureRaf()
          const expectedKey = resetKey
          captureRafRef.current = requestAnimationFrame(() => {
            captureRafRef.current = null
            if (!Object.is(prevResetKeyRef.current, expectedKey) || virtualizedRestoreActiveRef.current) {
              return
            }
            const curEl = scrollRef.current
            if (!curEl || !isVirtualizedScrollContainer(curEl)) return
            const postCaptured = captureVirtualizedTopAnchor(curEl)
            if (!postCaptured) return
            prevScrollTopRef.current = curEl.scrollTop
            prevTopIndexRef.current = postCaptured.topIndex
            prevTopSeqRef.current = postCaptured.topSeq
            prevTopSeqOffsetPxRef.current = postCaptured.topSeqOffsetPx
            recordSessionScrollAnchor(expectedKey, {
              scrollTop: curEl.scrollTop,
              isAtBottom: isAtBottomRef.current && !userScrolledUpRef.current,
              topIndex: postCaptured.topIndex,
              topSeq: postCaptured.topSeq,
              topSeqOffsetPx: postCaptured.topSeqOffsetPx,
            })
          })
        }
      }
    }
    if (userScrolledUpRef.current) {
      const inWheelDetachGuard = Date.now() < wheelDetachGuardRef.current
      const movedDown = el.scrollTop > prevScrollTopRef.current + 1
      const scrolledDownToBottom = movedDown && checkNearBottom(el)
      const notScrollable =
        !inWheelDetachGuard &&
        !virtualized &&
        !awaitingLiveHydrationRef.current &&
        el.scrollHeight <= el.clientHeight + 1
      const reachedExactBottom = notScrollable || (distance <= 2 && movedDown)
      if (scrolledDownToBottom || reachedExactBottom) {
        wheelDetachGuardRef.current = 0
        userScrolledUpRef.current = false
        isAtBottomRef.current = true
        hasNewContentRef.current = false
        setIsAtBottom(true)
        setHasNewContent(false)
      } else {
        isAtBottomRef.current = false
        setIsAtBottom(false)
      }
      prevScrollTopRef.current = el.scrollTop
      captureAndRecord(isAtBottomRef.current)
      return
    }
    if (el.scrollTop < prevScrollTopRef.current - 1 && el.scrollHeight > el.clientHeight + 1) {
      userScrolledUpRef.current = true
      isAtBottomRef.current = false
      setIsAtBottom(false)
      prevScrollTopRef.current = el.scrollTop
      captureAndRecord(false)
      return
    }
    const near = checkNearBottom(el)
    isAtBottomRef.current = near
    setIsAtBottom(near)
    if (near) {
      hasNewContentRef.current = false
      setHasNewContent(false)
    }
    prevScrollTopRef.current = el.scrollTop
    captureAndRecord(near)
  }, [checkNearBottom, scheduleFollowUpClamp, cancelCaptureRaf, resetKey])

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current
    userInteractedSinceMountRef.current = true
    wasNonScrollableSinceMountRef.current = false
    awaitingLiveHydrationTimedOutRef.current = false
    cancelRestoreStabilize()
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = false
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    hasNewContentRef.current = false
    setIsAtBottom(true)
    setHasNewContent(false)
    if (!el) return
    const outcome = syncScrollBottomOnLayout(el, true)
    if (outcome === 'clamped') scheduleFollowUpClamp()
    prevScrollTopRef.current = el.scrollTop
    prevTopIndexRef.current = null
    prevTopSeqRef.current = null
    prevTopSeqOffsetPxRef.current = null
    prevBlockAnchorRef.current = null
    lastObservedScrollHeightRef.current = el.scrollHeight
    if (typeof resetKey === 'string' && resetKey) {
      recordSessionScrollAnchor(
        resetKey,
        {
          scrollTop: el.scrollTop,
          isAtBottom: true,
          topIndex: null,
          topSeq: null,
          topSeqOffsetPx: null,
          blockAnchor: null,
          hasNewContent: false,
        },
        { immediate: true },
      )
    }
  }, [cancelRestoreStabilize, scheduleFollowUpClamp, resetKey])

  const pinToBottom = useCallback(() => {
    userInteractedSinceMountRef.current = true
    wasNonScrollableSinceMountRef.current = false
    awaitingLiveHydrationTimedOutRef.current = false
    cancelRestoreStabilize()
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = false
    pinnedPendingRef.current = true
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    hasNewContentRef.current = false
    setIsAtBottom(true)
    setHasNewContent(false)
    const el = scrollRef.current
    if (el) {
      const outcome = syncScrollBottomOnLayout(el, true)
      if (outcome === 'clamped') scheduleFollowUpClamp()
      prevScrollTopRef.current = el.scrollTop
      prevTopIndexRef.current = null
      prevTopSeqRef.current = null
      prevTopSeqOffsetPxRef.current = null
      prevBlockAnchorRef.current = null
      lastObservedScrollHeightRef.current = el.scrollHeight
    }
    if (pinTimerRef.current) clearTimeout(pinTimerRef.current)
    pinTimerRef.current = setTimeout(() => {
      pinnedPendingRef.current = false
      pinTimerRef.current = null
    }, 250)
  }, [cancelRestoreStabilize, scheduleFollowUpClamp])

  useEffect(
    () => () => {
      const unmountKey = prevResetKeyRef.current
      if (typeof unmountKey === 'string' && unmountKey) {
        const atBottom = isAtBottomRef.current && !userScrolledUpRef.current
        if (prevWasVirtualizedRef.current) {
          recordSessionScrollAnchor(
            unmountKey,
            {
              scrollTop: prevScrollTopRef.current,
              isAtBottom: atBottom,
              ...(prevTopIndexRef.current !== null
                ? {
                    topIndex: prevTopIndexRef.current,
                    topSeq: prevTopSeqRef.current,
                    topSeqOffsetPx: prevTopSeqOffsetPxRef.current,
                  }
                : {}),
            },
            { immediate: true },
          )
        } else {
          recordSessionScrollAnchor(
            unmountKey,
            {
              scrollTop: prevScrollTopRef.current,
              isAtBottom: atBottom,
              topIndex: null,
              topSeq: atBottom ? null : prevTopSeqRef.current,
              topSeqOffsetPx: atBottom ? null : prevTopSeqOffsetPxRef.current,
              blockAnchor: atBottom ? null : prevBlockAnchorRef.current,
              hasNewContent: atBottom ? false : hasNewContentRef.current,
            },
            { immediate: true },
          )
        }
      }
      cancelPin()
      cancelClampRaf()
      cancelCaptureRaf()
      cancelRestoreStabilize()
    },
    [cancelPin, cancelClampRaf, cancelCaptureRaf, cancelRestoreStabilize],
  )

  useEffect(() => {
    const el = scrollRef.current
    if (!el) return
    const onUserInteraction = (e: Event) => {
      userInteractedSinceMountRef.current = true
      wasNonScrollableSinceMountRef.current = false
      awaitingLiveHydrationTimedOutRef.current = false
      cancelRestoreStabilize()
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(el)
      if (
        e.type === 'keydown' &&
        'key' in e &&
        (e.key === 'PageUp' || e.key === 'ArrowUp' || e.key === 'Home') &&
        el.scrollHeight > el.clientHeight + 1
      ) {
        cancelPin()
        cancelClampRaf()
        programmaticJumpActiveRef.current = false
        prevScrollTopRef.current = el.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
      }
    }
    el.addEventListener('pointerdown', onUserInteraction, { passive: true })
    el.addEventListener('touchstart', onUserInteraction, { passive: true })
    el.addEventListener('keydown', onUserInteraction, { passive: true })
    return () => {
      el.removeEventListener('pointerdown', onUserInteraction)
      el.removeEventListener('touchstart', onUserInteraction)
      el.removeEventListener('keydown', onUserInteraction)
    }
  }, [cancelRestoreStabilize, cancelPin, cancelClampRaf])

  // Observe BOTH scroller `el` (clientHeight shrinkage e.g. ComposerQueueBar) AND `contentNode`
  // (scrollHeight growth/shrinkage e.g. live turn collapse or Phase-2 hydration).
  useEffect(() => {
    const el = scrollRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    const contentNode = el.firstElementChild
    if (isAtBottomRef.current && !userScrolledUpRef.current && !restoreActiveRef.current) {
      prevScrollTopRef.current = el.scrollTop
    }
    lastObservedScrollHeightRef.current = el.scrollHeight
    lastObservedClientHeightRef.current = el.clientHeight
    const observer = new ResizeObserver(() => {
      const scroller = scrollRef.current
      if (!scroller) return
      const nextHeight = scroller.scrollHeight
      const nextClientHeight = scroller.clientHeight
      if (
        nextHeight === lastObservedScrollHeightRef.current &&
        nextClientHeight === lastObservedClientHeightRef.current
      ) {
        return
      }
      lastObservedScrollHeightRef.current = nextHeight
      lastObservedClientHeightRef.current = nextClientHeight
      if (virtualizedRestoreActiveRef.current) return
      if (restoreActiveRef.current) {
        driveNonVirtualizedRestore(false)
        return
      }
      if (maybeRearmDelayedHydrationRestore(scroller)) {
        return
      }
      const follow =
        (isAtBottomRef.current || pinnedPendingRef.current) &&
        !userScrolledUpRef.current &&
        !restoreActiveRef.current &&
        !suppressAutoBottomRef.current &&
        !programmaticJumpActiveRef.current
      const outcome = syncScrollBottomOnLayout(scroller, follow)
      if (outcome === 'clamped') {
        if (userScrolledUpRef.current) programmaticClampTopRef.current = scroller.scrollTop
        scheduleFollowUpClamp()
        prevScrollTopRef.current = scroller.scrollTop
      } else if (outcome === 'followed') {
        programmaticFollowTopRef.current = scroller.scrollTop
        prevScrollTopRef.current = scroller.scrollTop
      }
    })
    observer.observe(el)
    if (contentNode) observer.observe(contentNode)
    return () => observer.disconnect()
  }, [scheduleFollowUpClamp, driveNonVirtualizedRestore, maybeRearmDelayedHydrationRestore])

  const depSig = deps.map((d) => String(d ?? '')).join('|')

  useLayoutEffect(() => {
    const isInitialMount = !didMountRef.current
    didMountRef.current = true
    const prevKey = prevResetKeyRef.current
    const resetChanged = !Object.is(prevKey, resetKey)
    prevResetKeyRef.current = resetKey
    const changed = prevDepSigRef.current !== '' && prevDepSigRef.current !== depSig
    prevDepSigRef.current = depSig
    const el = scrollRef.current
    const wasVirtualized = prevWasVirtualizedRef.current
    const virtualized = isVirtualizedScrollContainer(el)
    prevWasVirtualizedRef.current = virtualized
    if (isInitialMount || resetChanged) {
      // INV-V47-TAIL-02: NEVER read post-commit `el.scrollTop` when saving the previous session
      // on a shared `scrollRef` (switching to a shorter session synchronously clamps `el.scrollTop`
      // to `0` before this layout effect runs). Always persist `prevScrollTopRef.current`.
      if (resetChanged && typeof prevKey === 'string' && prevKey) {
        const atBottom = isAtBottomRef.current && !userScrolledUpRef.current
        if (wasVirtualized) {
          recordSessionScrollAnchor(
            prevKey,
            {
              scrollTop: prevScrollTopRef.current,
              isAtBottom: atBottom,
              ...(prevTopIndexRef.current !== null
                ? {
                    topIndex: prevTopIndexRef.current,
                    topSeq: prevTopSeqRef.current,
                    topSeqOffsetPx: prevTopSeqOffsetPxRef.current,
                  }
                : {}),
            },
            { immediate: true },
          )
        } else {
          recordSessionScrollAnchor(
            prevKey,
            {
              scrollTop: prevScrollTopRef.current,
              isAtBottom: atBottom,
              topIndex: null,
              topSeq: atBottom ? null : prevTopSeqRef.current,
              topSeqOffsetPx: atBottom ? null : prevTopSeqOffsetPxRef.current,
              blockAnchor: atBottom ? null : prevBlockAnchorRef.current,
              hasNewContent: atBottom ? false : hasNewContentRef.current,
            },
            { immediate: true },
          )
        }
      }
      cancelPin()
      cancelClampRaf()
      cancelCaptureRaf()
      cancelRestoreStabilize()
      userInteractedSinceMountRef.current = false
      awaitingLiveHydrationTimedOutRef.current = false
      wasNonScrollableSinceMountRef.current = Boolean(
        el && (el.clientHeight > 0 || el.scrollHeight > 0) && el.scrollHeight <= el.clientHeight + 1,
      )
      programmaticClampTopRef.current = null
      programmaticFollowTopRef.current = null
      wheelDetachGuardRef.current = 0
      clearUnclampedForwardHeight(el)
      if (suppressAutoBottomRef.current) {
        programmaticJumpActiveRef.current = true
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        syncUiFromRefs()
        prevTopIndexRef.current = null
        prevTopSeqRef.current = null
        prevTopSeqOffsetPxRef.current = null
        if (el) {
          prevScrollTopRef.current = el.scrollTop
          lastObservedScrollHeightRef.current = el.scrollHeight
        }
        return
      }
      const savedAnchor = typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null
      if (savedAnchor && !savedAnchor.isAtBottom) {
        programmaticJumpActiveRef.current = false
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        const savedHasNew = Boolean(savedAnchor.hasNewContent)
        hasNewContentRef.current = savedHasNew
        syncUiFromRefs()
        prevScrollTopRef.current = savedAnchor.scrollTop
        prevTopIndexRef.current = null
        prevTopSeqRef.current = virtualized ? null : savedAnchor.topSeq
        prevTopSeqOffsetPxRef.current = virtualized ? null : (savedAnchor.topSeqOffsetPx ?? null)
        prevBlockAnchorRef.current = virtualized ? null : (savedAnchor.blockAnchor ?? null)
        if (virtualized) {
          // Guard virtualized upward restore (entry points 1 & 2: resetChanged & initial mount)
          // so Commit 1 0px collapse / underestimated-height bottom contact cannot flip isAtBottom.
          startVirtualizedRestoreGuard(resetKey)
          if (el) lastObservedScrollHeightRef.current = el.scrollHeight
          return
        }
        if (el) {
          startRestoreStabilize(savedAnchor, resetKey)
        }
        return
      }
      programmaticJumpActiveRef.current = false
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
      hasNewContentRef.current = false
      syncUiFromRefs()
      prevTopIndexRef.current = null
      prevTopSeqRef.current = null
      prevTopSeqOffsetPxRef.current = null
      prevBlockAnchorRef.current = null
      if (virtualized) {
        // Defer virtualized initial/switch positioning to ChatMessageList / Virtuoso (0 competing scroll writes).
        if (el) {
          prevScrollTopRef.current = el.scrollTop
          lastObservedScrollHeightRef.current = el.scrollHeight
        }
        return
      }
      if (el) {
        if (el.scrollHeight <= el.clientHeight) {
          el.scrollTop = 0
        } else {
          el.scrollTop = el.scrollHeight
          const maxTop = Math.max(0, el.scrollHeight - el.clientHeight)
          if (el.scrollTop > maxTop + 1) unclampedForwardHeight.set(el, el.scrollHeight)
        }
        prevScrollTopRef.current = el.scrollTop
        lastObservedScrollHeightRef.current = el.scrollHeight
      }
      return
    }
    if (!el) return
    // Entry point 3 (cold eviction `0 -> N` or non-virtualized -> virtualized transition):
    // arm virtualized restore guard and preserve ChatMessageList's authoritative topIndex/topSeq.
    if (!wasVirtualized && virtualized && !suppressAutoBottomRef.current) {
      const savedAnchor = typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null
      if (savedAnchor && !savedAnchor.isAtBottom) {
        cancelPin()
        cancelClampRaf()
        programmaticClampTopRef.current = null
        clearUnclampedForwardHeight(el)
        programmaticJumpActiveRef.current = false
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        const savedHasNew = Boolean(savedAnchor.hasNewContent)
        hasNewContentRef.current = savedHasNew
        syncUiFromRefs()
        prevScrollTopRef.current = savedAnchor.scrollTop
        prevTopIndexRef.current = null
        prevTopSeqRef.current = null
        prevTopSeqOffsetPxRef.current = null
        startVirtualizedRestoreGuard(resetKey)
        lastObservedScrollHeightRef.current = el.scrollHeight
        return
      }
    }
    if (virtualizedRestoreActiveRef.current) {
      lastObservedScrollHeightRef.current = el.scrollHeight
      return
    }
    if (restoreActiveRef.current) {
      driveNonVirtualizedRestore(false)
      return
    }
    if (maybeRearmDelayedHydrationRestore(el)) {
      return
    }
    if (
      (isAtBottomRef.current || pinnedPendingRef.current) &&
      !suppressAutoBottomRef.current &&
      !programmaticJumpActiveRef.current
    ) {
      const follow = !userScrolledUpRef.current
      const outcome = syncScrollBottomOnLayout(el, follow)
      if (outcome === 'clamped') {
        if (userScrolledUpRef.current) programmaticClampTopRef.current = el.scrollTop
        scheduleFollowUpClamp()
      } else if (outcome === 'followed') {
        programmaticFollowTopRef.current = el.scrollTop
      }
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
      if (follow) {
        isAtBottomRef.current = true
        setIsAtBottom(true)
        setHasNewContent(false)
      }
      if (pinnedPendingRef.current && typeof requestAnimationFrame === 'function') {
        if (rafRef.current !== null && typeof cancelAnimationFrame === 'function') {
          cancelAnimationFrame(rafRef.current)
        }
        rafRef.current = requestAnimationFrame(() => {
          rafRef.current = null
          const target = scrollRef.current
          if (target && (isAtBottomRef.current || pinnedPendingRef.current) && !userScrolledUpRef.current) {
            const rafOutcome = syncScrollBottomOnLayout(target, true)
            if (rafOutcome === 'clamped') scheduleFollowUpClamp()
            else if (rafOutcome === 'followed') programmaticFollowTopRef.current = target.scrollTop
            prevScrollTopRef.current = target.scrollTop
            lastObservedScrollHeightRef.current = target.scrollHeight
          }
        })
      }
    } else {
      // Unconditional physical out-of-bounds clamp even when user scrolled up; 0 writes when in bounds.
      const outcome = syncScrollBottomOnLayout(el, false)
      if (outcome === 'clamped') {
        if (userScrolledUpRef.current) programmaticClampTopRef.current = el.scrollTop
        scheduleFollowUpClamp()
        prevScrollTopRef.current = el.scrollTop
      }
      lastObservedScrollHeightRef.current = el.scrollHeight
      reconcileDetachedUiState(el)
      if (changed && !restoreActiveRef.current) {
        hasNewContentRef.current = true
        setHasNewContent(true)
        if (typeof resetKey === 'string' && resetKey) {
          recordSessionScrollAnchor(resetKey, { hasNewContent: true })
        }
      }
    }
  }, [
    depSig,
    resetKey,
    cancelPin,
    cancelClampRaf,
    cancelCaptureRaf,
    cancelRestoreStabilize,
    startRestoreStabilize,
    driveNonVirtualizedRestore,
    maybeRearmDelayedHydrationRestore,
    startVirtualizedRestoreGuard,
    scheduleFollowUpClamp,
    syncUiFromRefs,
    reconcileDetachedUiState,
    awaitingLiveHydration,
  ])

  return {
    scrollRef,
    isAtBottom: effectiveIsAtBottom,
    showScrollButton: !effectiveIsAtBottom,
    hasNewContent: effectiveHasNewContent,
    onScroll,
    onWheel,
    scrollToBottom,
    pinToBottom,
    cancelPin,
    detachForProgrammaticJump,
    syncSettledAnchor,
  }
}
