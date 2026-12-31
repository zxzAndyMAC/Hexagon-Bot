// V413 §4 (INV-V413-SEC4-02): Pure DOM helper for live->persisted block-level scroll anchoring.
// Captures the first visible content block inside a live bubble via O(log B) binary search and
// compensates any height delta (|delta| > 1px, +/-2px accuracy) synchronously on settle.

export interface LiveSettleBlockAnchor {
  turnId: string
  blockIndex: number
  tagName: string
  textPrefix: string
  offsetTopPx: number
}

const READABLE_BLOCK_SELECTOR = 'h1, h2, h3, h4, h5, h6, p, pre, blockquote, table, ul, ol, hr'

function escapeAttrValue(value: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(value)
  }
  return value.replace(/["\\]/g, '\\$&')
}

function getReadableBlocks(article: HTMLElement): HTMLElement[] {
  const bodyRoot = article.querySelector<HTMLElement>('.msg-body') ?? article
  const directMatches = Array.from(bodyRoot.querySelectorAll<HTMLElement>(READABLE_BLOCK_SELECTOR))
  if (directMatches.length > 0) return directMatches
  return Array.from(bodyRoot.children).filter((n): n is HTMLElement => n instanceof HTMLElement)
}

function normalizeTextPrefix(el: HTMLElement): string {
  return (el.textContent ?? '').replace(/\s+/g, ' ').trim().slice(0, 64)
}

/**
 * O(log B) binary search for the first block inside the live turn bubble intersecting the
 * scroller viewport top (`rect.bottom > scrollerRect.top + 1`).
 */
export function captureLiveSettleBlockAnchor(
  scroller: HTMLElement | null | undefined,
  turnId: string,
): LiveSettleBlockAnchor | null {
  if (!scroller || !turnId) return null
  const scrollerRect = scroller.getBoundingClientRect()
  if (scrollerRect.height <= 0) return null
  const escaped = escapeAttrValue(turnId)
  const article =
    scroller.querySelector<HTMLElement>(`article[data-slot="live-turn"][data-turn-id="${escaped}"]`) ??
    scroller.querySelector<HTMLElement>(`[data-turn-id="${escaped}"]`)
  if (!article) return null
  const articleRect = article.getBoundingClientRect()
  if (articleRect.bottom <= scrollerRect.top + 1 || articleRect.top >= scrollerRect.bottom) {
    return null
  }
  const blocks = getReadableBlocks(article)
  if (blocks.length === 0) {
    return {
      turnId,
      blockIndex: -1,
      tagName: article.tagName.toLowerCase(),
      textPrefix: normalizeTextPrefix(article),
      offsetTopPx: articleRect.top - scrollerRect.top,
    }
  }
  let lo = 0
  let hi = blocks.length - 1
  let found = -1
  while (lo <= hi) {
    const mid = (lo + hi) >> 1
    const rect = blocks[mid].getBoundingClientRect()
    if (rect.bottom > scrollerRect.top + 1) {
      found = mid
      hi = mid - 1
    } else {
      lo = mid + 1
    }
  }
  if (found < 0) return null
  const target = blocks[found]
  const targetRect = target.getBoundingClientRect()
  return {
    turnId,
    blockIndex: found,
    tagName: target.tagName.toLowerCase(),
    textPrefix: normalizeTextPrefix(target),
    offsetTopPx: targetRect.top - scrollerRect.top,
  }
}

/**
 * Restores viewport alignment onto the settled persisted assistant article matching `anchor.turnId`.
 * Returns the applied `scrollTop` when compensation was applied, or `null` when skipped/not found.
 */
export function restoreLiveSettleBlockAnchor(
  scroller: HTMLElement | null | undefined,
  anchor: LiveSettleBlockAnchor | null | undefined,
): number | null {
  if (!scroller || !anchor?.turnId) return null
  const scrollerRect = scroller.getBoundingClientRect()
  if (scrollerRect.height <= 0) return null
  const escaped = escapeAttrValue(anchor.turnId)
  const article =
    scroller.querySelector<HTMLElement>(
      `article[data-entry-kind="assistant_message"][data-turn-id="${escaped}"]`,
    ) ??
    scroller.querySelector<HTMLElement>(
      `[data-turn-id="${escaped}"]:not([data-slot="live-turn"])`,
    )
  if (!article) return null
  const blocks = getReadableBlocks(article)
  let target: HTMLElement = article
  if (blocks.length > 0 && anchor.blockIndex >= 0) {
    const direct = blocks[anchor.blockIndex]
    if (
      direct &&
      direct.tagName.toLowerCase() === anchor.tagName &&
      (!anchor.textPrefix || normalizeTextPrefix(direct) === anchor.textPrefix)
    ) {
      target = direct
    } else if (anchor.textPrefix) {
      const byMatch = blocks.find(
        (el) =>
          el.tagName.toLowerCase() === anchor.tagName &&
          normalizeTextPrefix(el) === anchor.textPrefix,
      )
      target = byMatch ?? blocks[Math.min(anchor.blockIndex, blocks.length - 1)]
    } else {
      target = blocks[Math.min(anchor.blockIndex, blocks.length - 1)]
    }
  }
  const targetRect = target.getBoundingClientRect()
  const delta = targetRect.top - scrollerRect.top - anchor.offsetTopPx
  if (Math.abs(delta) <= 1) return null
  const maxScrollTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
  const rawNext = Math.max(0, scroller.scrollTop + delta)
  const nextScrollTop = maxScrollTop > 0 ? Math.min(rawNext, maxScrollTop) : rawNext
  scroller.scrollTop = nextScrollTop
  return scroller.scrollTop
}
