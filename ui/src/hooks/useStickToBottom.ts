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
}

function advanceScrollTopToBottom(el: HTMLElement): boolean {
  const maxScrollTop = Math.max(0, el.scrollHeight - el.clientHeight)
  if (maxScrollTop - el.scrollTop > 1) {
    el.scrollTop = el.scrollHeight
    return true
  }
  return false
}

export function useStickToBottom(
  deps: readonly unknown[],
  thresholdPx = 48,
  resetKey?: unknown,
): StickToBottomResult {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const isAtBottomRef = useRef(true)
  const userScrolledUpRef = useRef(false)
  const prevScrollTopRef = useRef(0)
  const pinnedPendingRef = useRef(false)
  const pinTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const rafRef = useRef<number | null>(null)
  const prevDepSigRef = useRef<string>('')
  const prevResetKeyRef = useRef<unknown>(resetKey)
  const lastObservedScrollHeightRef = useRef<number>(0)
  const [isAtBottom, setIsAtBottom] = useState(true)
  const [hasNewContent, setHasNewContent] = useState(false)

  const checkNearBottom = useCallback(
    (el: HTMLElement): boolean => {
      const distance = el.scrollHeight - el.scrollTop - el.clientHeight
      return distance <= thresholdPx
    },
    [thresholdPx],
  )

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

  const onWheel = useCallback(
    (e: React.WheelEvent<HTMLElement>) => {
      cancelPin()
      const el = scrollRef.current
      if (e.deltaY < 0 && el && el.scrollHeight > el.clientHeight + 1) {
        prevScrollTopRef.current = el.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
      }
    },
    [cancelPin],
  )

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    if (pinnedPendingRef.current) {
      advanceScrollTopToBottom(el)
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
      setIsAtBottom(true)
      setHasNewContent(false)
      return
    }
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight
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
      return
    }
    const near = checkNearBottom(el)
    isAtBottomRef.current = near
    setIsAtBottom(near)
    if (near) {
      setHasNewContent(false)
    }
    prevScrollTopRef.current = el.scrollTop
  }, [checkNearBottom])

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    if (!el) return
    advanceScrollTopToBottom(el)
    prevScrollTopRef.current = el.scrollTop
    lastObservedScrollHeightRef.current = el.scrollHeight
  }, [])

  const pinToBottom = useCallback(() => {
    pinnedPendingRef.current = true
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    const el = scrollRef.current
    if (el) {
      advanceScrollTopToBottom(el)
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
    }
    if (pinTimerRef.current) clearTimeout(pinTimerRef.current)
    pinTimerRef.current = setTimeout(() => {
      pinnedPendingRef.current = false
      pinTimerRef.current = null
    }, 250)
  }, [])

  useEffect(
    () => () => {
      cancelPin()
    },
    [cancelPin],
  )

  // Observe async content growth (e.g. code highlight, image decode, thinking block expand)
  // monotonically: only advance scrollTop when locked to bottom AND scrollHeight strictly grew.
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
      const grew = nextHeight > lastObservedScrollHeightRef.current
      lastObservedScrollHeightRef.current = nextHeight
      if (grew && (isAtBottomRef.current || pinnedPendingRef.current)) {
        advanceScrollTopToBottom(scroller)
        prevScrollTopRef.current = scroller.scrollTop
      }
    })
    observer.observe(contentNode)
    return () => observer.disconnect()
  }, [])

  const depSig = deps.map((d) => String(d ?? '')).join('|')

  useLayoutEffect(() => {
    const resetChanged = !Object.is(prevResetKeyRef.current, resetKey)
    prevResetKeyRef.current = resetKey
    const changed = prevDepSigRef.current !== '' && prevDepSigRef.current !== depSig
    prevDepSigRef.current = depSig
    const el = scrollRef.current
    if (resetChanged) {
      cancelPin()
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
      setIsAtBottom(true)
      setHasNewContent(false)
      if (el) {
        if (el.scrollHeight <= el.clientHeight) {
          el.scrollTop = 0
        } else {
          el.scrollTop = el.scrollHeight
        }
        prevScrollTopRef.current = el.scrollTop
        lastObservedScrollHeightRef.current = el.scrollHeight
      }
      return
    }
    if (!el) return
    if (isAtBottomRef.current || pinnedPendingRef.current) {
      advanceScrollTopToBottom(el)
      prevScrollTopRef.current = el.scrollTop
      lastObservedScrollHeightRef.current = el.scrollHeight
      isAtBottomRef.current = true
      setIsAtBottom(true)
      setHasNewContent(false)
      if (pinnedPendingRef.current && typeof requestAnimationFrame === 'function') {
        if (rafRef.current !== null && typeof cancelAnimationFrame === 'function') {
          cancelAnimationFrame(rafRef.current)
        }
        rafRef.current = requestAnimationFrame(() => {
          rafRef.current = null
          const target = scrollRef.current
          if (target && (isAtBottomRef.current || pinnedPendingRef.current)) {
            advanceScrollTopToBottom(target)
            prevScrollTopRef.current = target.scrollTop
            lastObservedScrollHeightRef.current = target.scrollHeight
          }
        })
      }
    } else if (changed) {
      setHasNewContent(true)
    }
  }, [depSig, resetKey, cancelPin])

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
  }
}
