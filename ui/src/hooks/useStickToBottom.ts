// P0-1 & P1-4: Lightweight stick-to-bottom scroll hook for streaming chat timelines.
// - Auto-follows streaming output when within `<= thresholdPx` (default 48px) of bottom.
// - Immediately detaches when the user scrolls up; NEVER fights the user's scrollbar.
// - `pinToBottom()` force-pins through layout/height jumps when the user sends a long message
//   so the floating "Scroll to bottom" pill never spuriously flashes on send, while yielding
//   immediately on genuine user scroll intent (`cancelPin`).
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'

export interface StickToBottomResult {
  scrollRef: React.RefObject<HTMLDivElement | null>
  isAtBottom: boolean
  showScrollButton: boolean
  hasNewContent: boolean
  onScroll: () => void
  scrollToBottom: () => void
  pinToBottom: () => void
  cancelPin: () => void
}

export function useStickToBottom(
  deps: readonly unknown[],
  thresholdPx = 48,
): StickToBottomResult {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const isAtBottomRef = useRef(true)
  const pinnedPendingRef = useRef(false)
  const pinTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const rafRef = useRef<number | null>(null)
  const prevDepSigRef = useRef<string>('')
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

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    if (pinnedPendingRef.current) {
      el.scrollTop = el.scrollHeight
      isAtBottomRef.current = true
      setIsAtBottom(true)
      setHasNewContent(false)
      return
    }
    const near = checkNearBottom(el)
    isAtBottomRef.current = near
    setIsAtBottom(near)
    if (near) {
      setHasNewContent(false)
    }
  }, [checkNearBottom])

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    if (!el) return
    if (typeof el.scrollTo === 'function') {
      try {
        el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
      } catch {
        el.scrollTop = el.scrollHeight
      }
    }
    el.scrollTop = el.scrollHeight
  }, [])

  const pinToBottom = useCallback(() => {
    pinnedPendingRef.current = true
    isAtBottomRef.current = true
    setIsAtBottom(true)
    setHasNewContent(false)
    const el = scrollRef.current
    if (el) {
      el.scrollTop = el.scrollHeight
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

  const depSig = deps.map((d) => String(d ?? '')).join('|')

  useLayoutEffect(() => {
    const changed = prevDepSigRef.current !== '' && prevDepSigRef.current !== depSig
    prevDepSigRef.current = depSig
    const el = scrollRef.current
    if (!el) return
    if (isAtBottomRef.current || pinnedPendingRef.current) {
      el.scrollTop = el.scrollHeight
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
            target.scrollTop = target.scrollHeight
          }
        })
      }
    } else if (changed) {
      setHasNewContent(true)
    }
  }, [depSig])

  return {
    scrollRef,
    isAtBottom,
    showScrollButton: !isAtBottom,
    hasNewContent,
    onScroll,
    scrollToBottom,
    pinToBottom,
    cancelPin,
  }
}
