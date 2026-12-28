// P0-1 + P1-4 + D67: Monotonic, zero-jitter stick-to-bottom scroll hook for streaming chat timelines.
// - Auto-follows streaming output monotonically (no smooth-scroll oscillation) when within `<= thresholdPx` (48px).
// - Immediately detaches on upward wheel/scroll intent (even within the 48px band); NEVER fights the user's scrollbar.
// - `pinToBottom()` force-pins through layout/height jumps when the user sends a long message
//   so the floating "Scroll to bottom" pill never spuriously flashes on send, while yielding
//   immediately on genuine user scroll intent (`cancelPin` / `onWheel`).
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'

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
}

export type ScrollSyncOutcome = 'clamped' | 'followed' | 'noop'

export interface SessionScrollAnchor {
  scrollTop: number
  isAtBottom: boolean
  topIndex: number | null
  topSeq: number | null
}

export const SESSION_SCROLL_ANCHOR_LRU_CAP = 64

// Bounded 64-slot LRU scroll anchor cache keyed by sessionId (INV-V44-13).
const sessionScrollAnchorById = new Map<string, SessionScrollAnchor>()

export function getSessionScrollAnchor(sessionId: string | null | undefined): SessionScrollAnchor | null {
  if (!sessionId) return null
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
): void {
  if (!sessionId) return
  const prev = sessionScrollAnchorById.get(sessionId)
  const next: SessionScrollAnchor = {
    scrollTop: patch.scrollTop !== undefined ? Math.max(0, patch.scrollTop) : (prev?.scrollTop ?? 0),
    isAtBottom: patch.isAtBottom !== undefined ? patch.isAtBottom : (prev?.isAtBottom ?? true),
    topIndex: patch.topIndex !== undefined ? patch.topIndex : (prev?.topIndex ?? null),
    topSeq: patch.topSeq !== undefined ? patch.topSeq : (prev?.topSeq ?? null),
  }
  sessionScrollAnchorById.delete(sessionId)
  sessionScrollAnchorById.set(sessionId, next)
  if (sessionScrollAnchorById.size > SESSION_SCROLL_ANCHOR_LRU_CAP) {
    const oldestKey = sessionScrollAnchorById.keys().next().value
    if (oldestKey !== undefined) sessionScrollAnchorById.delete(oldestKey)
  }
}

export function clearSessionScrollAnchors(): void {
  sessionScrollAnchorById.clear()
}

export function getSessionScrollAnchorCount(): number {
  return sessionScrollAnchorById.size
}

// Tracks forward-follow `el.scrollTop = el.scrollHeight` writes that were NOT synchronously clamped
// by a non-clamping mock DOM (e.g. HappyDOM). Always empty in real browsers / WKWebView because
// native `scrollTop` clamps to `maxScrollTop` synchronously on assignment.
const unclampedForwardHeight = new WeakMap<HTMLElement, number>()

export function clearUnclampedForwardHeight(el: HTMLElement | null | undefined): void {
  if (el) unclampedForwardHeight.delete(el)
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
): StickToBottomResult {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const isAtBottomRef = useRef(true)
  const userScrolledUpRef = useRef(false)
  const suppressAutoBottomRef = useRef(suppressAutoBottom)
  const programmaticJumpActiveRef = useRef(false)
  const prevScrollTopRef = useRef(0)
  const programmaticClampTopRef = useRef<number | null>(null)
  const pinnedPendingRef = useRef(false)
  const pinTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const rafRef = useRef<number | null>(null)
  const clampRafRef = useRef<number | null>(null)
  const prevDepSigRef = useRef<string>('')
  const prevResetKeyRef = useRef<unknown>(resetKey)
  const lastObservedScrollHeightRef = useRef<number>(0)
  const [isAtBottom, setIsAtBottom] = useState(() => {
    const initialAnchor = typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null
    return !(initialAnchor && !initialAnchor.isAtBottom)
  })
  const [hasNewContent, setHasNewContent] = useState(false)
  const [syncedResetKey, setSyncedResetKey] = useState<unknown>(resetKey)
  if (!Object.is(syncedResetKey, resetKey)) {
    setSyncedResetKey(resetKey)
    const nextSaved = typeof resetKey === 'string' && resetKey ? getSessionScrollAnchor(resetKey) : null
    const nextAtBottom = !suppressAutoBottom && !(nextSaved && !nextSaved.isAtBottom)
    setIsAtBottom(nextAtBottom)
    setHasNewContent(false)
  }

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

  const cancelClampRaf = useCallback(() => {
    if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(clampRafRef.current)
      clampRafRef.current = null
    }
  }, [])

  const scheduleFollowUpClamp = useCallback(() => {
    if (typeof requestAnimationFrame !== 'function') return
    cancelClampRaf()
    clampRafRef.current = requestAnimationFrame(() => {
      clampRafRef.current = null
      const target = scrollRef.current
      if (!target) return
      clearUnclampedForwardHeight(target)
      const follow =
        (isAtBottomRef.current || pinnedPendingRef.current) &&
        !userScrolledUpRef.current &&
        !suppressAutoBottomRef.current &&
        !programmaticJumpActiveRef.current
      const outcome = syncScrollBottomOnLayout(target, follow)
      if (outcome === 'clamped' && userScrolledUpRef.current) {
        programmaticClampTopRef.current = target.scrollTop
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
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = true
    userScrolledUpRef.current = true
    isAtBottomRef.current = false
    setIsAtBottom(false)
    clearUnclampedForwardHeight(scrollRef.current)
  }, [cancelPin, cancelClampRaf])

  const onWheel = useCallback(
    (e: React.WheelEvent<HTMLElement>) => {
      cancelPin()
      programmaticJumpActiveRef.current = false
      programmaticClampTopRef.current = null
      const el = scrollRef.current
      clearUnclampedForwardHeight(el)
      if (e.deltaY < 0 && el && el.scrollHeight > el.clientHeight + 1) {
        prevScrollTopRef.current = el.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
        if (typeof resetKey === 'string' && resetKey) {
          recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: false })
        }
      }
    },
    [cancelPin, resetKey],
  )

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    if (programmaticClampTopRef.current !== null) {
      const clampedTop = programmaticClampTopRef.current
      programmaticClampTopRef.current = null
      if (userScrolledUpRef.current && Math.abs(el.scrollTop - clampedTop) <= 1) {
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
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight
    if (programmaticJumpActiveRef.current || suppressAutoBottomRef.current) {
      const near = checkNearBottom(el)
      isAtBottomRef.current = false
      setIsAtBottom(near)
      prevScrollTopRef.current = el.scrollTop
      return
    }
    if (userScrolledUpRef.current) {
      const scrolledDownToBottom = el.scrollTop > prevScrollTopRef.current && checkNearBottom(el)
      const notScrollable = el.scrollHeight <= el.clientHeight + 1
      const reachedExactBottom =
        notScrollable || (distance <= 2 && el.scrollTop >= prevScrollTopRef.current)
      if (scrolledDownToBottom || reachedExactBottom) {
        userScrolledUpRef.current = false
        isAtBottomRef.current = true
        setIsAtBottom(true)
        setHasNewContent(false)
      } else {
        isAtBottomRef.current = false
        setIsAtBottom(false)
      }
      prevScrollTopRef.current = el.scrollTop
      if (typeof resetKey === 'string' && resetKey) {
        recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: isAtBottomRef.current })
      }
      return
    }
    const near = checkNearBottom(el)
    isAtBottomRef.current = near
    setIsAtBottom(near)
    if (near) {
      setHasNewContent(false)
    }
    prevScrollTopRef.current = el.scrollTop
    if (typeof resetKey === 'string' && resetKey) {
      recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: near })
    }
  }, [checkNearBottom, scheduleFollowUpClamp, resetKey])

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = false
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    if (!el) return
    const outcome = syncScrollBottomOnLayout(el, true)
    if (outcome === 'clamped') scheduleFollowUpClamp()
    prevScrollTopRef.current = el.scrollTop
    lastObservedScrollHeightRef.current = el.scrollHeight
    if (typeof resetKey === 'string' && resetKey) {
      recordSessionScrollAnchor(resetKey, { scrollTop: el.scrollTop, isAtBottom: true })
    }
  }, [scheduleFollowUpClamp, resetKey])

  const pinToBottom = useCallback(() => {
    programmaticClampTopRef.current = null
    programmaticJumpActiveRef.current = false
    pinnedPendingRef.current = true
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    const el = scrollRef.current
    if (el) {
      const outcome = syncScrollBottomOnLayout(el, true)
      if (outcome === 'clamped') scheduleFollowUpClamp()
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
    }
    if (pinTimerRef.current) clearTimeout(pinTimerRef.current)
    pinTimerRef.current = setTimeout(() => {
      pinnedPendingRef.current = false
      pinTimerRef.current = null
    }, 250)
  }, [scheduleFollowUpClamp])

  useEffect(
    () => () => {
      cancelPin()
      cancelClampRaf()
    },
    [cancelPin, cancelClampRaf],
  )

  useEffect(() => {
    const el = scrollRef.current
    if (!el) return
    const onUserInteraction = () => {
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(el)
    }
    el.addEventListener('pointerdown', onUserInteraction, { passive: true })
    el.addEventListener('touchstart', onUserInteraction, { passive: true })
    el.addEventListener('keydown', onUserInteraction, { passive: true })
    return () => {
      el.removeEventListener('pointerdown', onUserInteraction)
      el.removeEventListener('touchstart', onUserInteraction)
      el.removeEventListener('keydown', onUserInteraction)
    }
  }, [])

  // Observe both growth AND shrinkage (e.g. live turn collapse) so WKWebView never overshoots into blank space,
  // while preserving user scroll-up position when in bounds.
  useEffect(() => {
    const el = scrollRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    const contentNode = el.firstElementChild
    if (!contentNode) return
    prevScrollTopRef.current = el.scrollTop
    lastObservedScrollHeightRef.current = el.scrollHeight
    const observer = new ResizeObserver(() => {
      const scroller = scrollRef.current
      if (!scroller) return
      const nextHeight = scroller.scrollHeight
      if (nextHeight === lastObservedScrollHeightRef.current) return
      lastObservedScrollHeightRef.current = nextHeight
      const follow =
        (isAtBottomRef.current || pinnedPendingRef.current) &&
        !userScrolledUpRef.current &&
        !suppressAutoBottomRef.current &&
        !programmaticJumpActiveRef.current
      const outcome = syncScrollBottomOnLayout(scroller, follow)
      if (outcome === 'clamped') {
        if (userScrolledUpRef.current) programmaticClampTopRef.current = scroller.scrollTop
        scheduleFollowUpClamp()
        prevScrollTopRef.current = scroller.scrollTop
      } else if (outcome === 'followed') {
        prevScrollTopRef.current = scroller.scrollTop
      }
    })
    observer.observe(contentNode)
    return () => observer.disconnect()
  }, [scheduleFollowUpClamp])

  const depSig = deps.map((d) => String(d ?? '')).join('|')

  useLayoutEffect(() => {
    const prevKey = prevResetKeyRef.current
    const resetChanged = !Object.is(prevKey, resetKey)
    prevResetKeyRef.current = resetKey
    const changed = prevDepSigRef.current !== '' && prevDepSigRef.current !== depSig
    prevDepSigRef.current = depSig
    const el = scrollRef.current
    if (resetChanged) {
      if (typeof prevKey === 'string' && prevKey && el) {
        recordSessionScrollAnchor(prevKey, {
          scrollTop: el.scrollTop,
          isAtBottom: isAtBottomRef.current && !userScrolledUpRef.current,
        })
      }
      cancelPin()
      cancelClampRaf()
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(el)
      if (suppressAutoBottomRef.current) {
        programmaticJumpActiveRef.current = true
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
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
        if (el) {
          const maxTop = Math.max(0, el.scrollHeight - el.clientHeight)
          el.scrollTop = maxTop > 0 ? Math.min(savedAnchor.scrollTop, maxTop) : savedAnchor.scrollTop
          prevScrollTopRef.current = el.scrollTop
          lastObservedScrollHeightRef.current = el.scrollHeight
        }
        return
      }
      programmaticJumpActiveRef.current = false
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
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
      if (changed) {
        setHasNewContent(true)
      }
    }
  }, [depSig, resetKey, cancelPin, cancelClampRaf, scheduleFollowUpClamp])

  return {
    scrollRef,
    isAtBottom,
    showScrollButton: !isAtBottom,
    hasNewContent,
    onScroll,
    onWheel,
    scrollToBottom,
    pinToBottom,
    cancelPin,
    detachForProgrammaticJump,
  }
}
