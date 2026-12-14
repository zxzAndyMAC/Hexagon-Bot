// P0-1: Lightweight stick-to-bottom scroll hook for streaming chat timelines.
// - Auto-follows streaming output when within `<= thresholdPx` (default 48px) of bottom.
// - Immediately detaches when the user scrolls up; NEVER fights the user's scrollbar.
// - Exposes `showScrollButton`, `hasNewContent`, and `scrollToBottom()` for the floating pill.
import { useCallback, useEffect, useRef, useState } from 'react'

export interface StickToBottomResult {
  scrollRef: React.RefObject<HTMLDivElement | null>
  isAtBottom: boolean
  showScrollButton: boolean
  hasNewContent: boolean
  onScroll: () => void
  scrollToBottom: () => void
}

export function useStickToBottom(
  deps: readonly unknown[],
  thresholdPx = 48,
): StickToBottomResult {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const isAtBottomRef = useRef(true)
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

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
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

  const depSig = deps.map((d) => String(d ?? '')).join('|')

  useEffect(() => {
    const changed = prevDepSigRef.current !== '' && prevDepSigRef.current !== depSig
    prevDepSigRef.current = depSig
    const el = scrollRef.current
    if (!el) return
    if (isAtBottomRef.current) {
      el.scrollTop = el.scrollHeight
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
  }
}
