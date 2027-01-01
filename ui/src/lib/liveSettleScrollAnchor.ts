// V413 §4 + V414 §3: Pure DOM helpers for viewport block-level scroll anchoring across
// live->persisted settle (in-place and background) and non-virtualized session switches.
// Captures the first visible readable content block via O(log B) binary search and restores
// alignment within +/-2px accuracy.

export interface LiveSettleBlockAnchor {
  turnId: string
  blockIndex: number
  tagName: string
  textPrefix: string
  offsetTopPx: number
}

export interface ContentBlockAnchor {
  seq: number | null
  turnId: string | null
  blockIndex: number
  tagName: string
  textPrefix: string
  offsetTopPx: number
}

export interface RestoreBlockAnchorResult {
  applied: boolean
  scrollTop: number
  targetFound: boolean
  driftPx: number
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

function captureBlockInsideArticle(
  article: HTMLElement,
  scrollerRect: DOMRect,
  seq: number | null,
  turnId: string | null,
): ContentBlockAnchor | null {
  const articleRect = article.getBoundingClientRect()
  if (articleRect.bottom <= scrollerRect.top + 1 || articleRect.top >= scrollerRect.bottom) {
    return null
  }
  const blocks = getReadableBlocks(article)
  if (blocks.length === 0) {
    return {
      seq,
      turnId,
      blockIndex: -1,
      tagName: article.tagName.toLowerCase(),
      textPrefix: normalizeTextPrefix(article),
      offsetTopPx: Math.round(articleRect.top - scrollerRect.top),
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
    seq,
    turnId,
    blockIndex: found,
    tagName: target.tagName.toLowerCase(),
    textPrefix: normalizeTextPrefix(target),
    offsetTopPx: Math.round(targetRect.top - scrollerRect.top),
  }
}

function findMatchingBlock(
  article: HTMLElement,
  anchor: Pick<ContentBlockAnchor, 'blockIndex' | 'tagName' | 'textPrefix'>,
): HTMLElement {
  const blocks = getReadableBlocks(article)
  if (blocks.length === 0 || anchor.blockIndex < 0) return article
  const direct = blocks[anchor.blockIndex]
  if (
    direct &&
    direct.tagName.toLowerCase() === anchor.tagName &&
    (!anchor.textPrefix || normalizeTextPrefix(direct) === anchor.textPrefix)
  ) {
    return direct
  }
  if (anchor.textPrefix) {
    const byMatch = blocks.find(
      (el) =>
        el.tagName.toLowerCase() === anchor.tagName &&
        normalizeTextPrefix(el) === anchor.textPrefix,
    )
    if (byMatch) return byMatch
  }
  return blocks[Math.min(anchor.blockIndex, blocks.length - 1)]
}

/**
 * O(log B) viewport block capture across BOTH `[data-slot="live-turn"]` AND persisted `[data-entry-seq]`,
 * carrying both `seq` and `turnId` so background live->persisted settle bridges seamlessly.
 */
export function captureViewportBlockAnchor(
  scroller: HTMLElement | null | undefined,
): ContentBlockAnchor | null {
  if (!scroller) return null
  const scrollerRect = scroller.getBoundingClientRect()
  if (scrollerRect.height <= 0) return null
  const candidates = scroller.querySelectorAll<HTMLElement>(
    'article[data-slot="live-turn"], [data-entry-seq]',
  )
  for (let i = 0; i < candidates.length; i += 1) {
    const node = candidates[i]
    const rect = node.getBoundingClientRect()
    if (rect.height <= 0 && rect.top === 0 && rect.bottom === 0) continue
    if (rect.bottom > scrollerRect.top + 1 && rect.top < scrollerRect.bottom) {
      const rawSeq = node.getAttribute('data-entry-seq')
      const parsedSeq = rawSeq != null ? Number(rawSeq) : Number.NaN
      const seq = Number.isFinite(parsedSeq) ? parsedSeq : null
      const rawTurnId = node.getAttribute('data-turn-id')?.trim() || null
      return captureBlockInsideArticle(node, scrollerRect, seq, rawTurnId)
    }
  }
  return null
}

/**
 * Restores viewport alignment onto the article matching `anchor.seq` or `anchor.turnId`
 * (preferring settled persisted assistant articles over live-turn bubbles when bridging settle).
 */
export function restoreViewportBlockAnchor(
  scroller: HTMLElement | null | undefined,
  anchor: ContentBlockAnchor | null | undefined,
  options?: { minDeltaPx?: number },
): RestoreBlockAnchorResult {
  if (!scroller || !anchor || (anchor.seq == null && !anchor.turnId)) {
    return { applied: false, scrollTop: scroller?.scrollTop ?? 0, targetFound: false, driftPx: Number.POSITIVE_INFINITY }
  }
  const scrollerRect = scroller.getBoundingClientRect()
  if (scrollerRect.height <= 0) {
    return { applied: false, scrollTop: scroller.scrollTop, targetFound: false, driftPx: Number.POSITIVE_INFINITY }
  }
  let article: HTMLElement | null = null
  if (anchor.seq != null) {
    article = scroller.querySelector<HTMLElement>(`[data-entry-seq="${anchor.seq}"]`)
  }
  if (!article && anchor.turnId) {
    const escaped = escapeAttrValue(anchor.turnId)
    article =
      scroller.querySelector<HTMLElement>(
        `article[data-entry-kind="assistant_message"][data-turn-id="${escaped}"]`,
      ) ??
      scroller.querySelector<HTMLElement>(
        `[data-turn-id="${escaped}"]:not([data-slot="live-turn"])`,
      ) ??
      scroller.querySelector<HTMLElement>(`[data-turn-id="${escaped}"]`)
  }
  if (!article) {
    return { applied: false, scrollTop: scroller.scrollTop, targetFound: false, driftPx: Number.POSITIVE_INFINITY }
  }
  const fullTextPending =
    article.getAttribute('data-full-text-pending') === 'true' ||
    article.closest('[data-full-text-pending="true"]') !== null
  if (fullTextPending) {
    return { applied: false, scrollTop: scroller.scrollTop, targetFound: false, driftPx: Number.POSITIVE_INFINITY }
  }
  const blocks = getReadableBlocks(article)
  if (anchor.blockIndex >= 0 && anchor.blockIndex >= blocks.length) {
    return { applied: false, scrollTop: scroller.scrollTop, targetFound: false, driftPx: Number.POSITIVE_INFINITY }
  }
  const target = findMatchingBlock(article, anchor)
  const targetRect = target.getBoundingClientRect()
  const delta = targetRect.top - scrollerRect.top - anchor.offsetTopPx
  const minDelta = options?.minDeltaPx ?? 1
  if (Math.abs(delta) <= minDelta) {
    return { applied: false, scrollTop: scroller.scrollTop, targetFound: true, driftPx: Math.abs(delta) }
  }
  const maxScrollTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
  const rawNext = Math.max(0, scroller.scrollTop + delta)
  const nextScrollTop = maxScrollTop > 0 ? Math.min(rawNext, maxScrollTop) : rawNext
  scroller.scrollTop = nextScrollTop
  return {
    applied: true,
    scrollTop: scroller.scrollTop,
    targetFound: true,
    driftPx: Math.abs(rawNext - scroller.scrollTop),
  }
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
  const captured = captureBlockInsideArticle(article, scrollerRect, null, turnId)
  if (!captured) return null
  return {
    turnId,
    blockIndex: captured.blockIndex,
    tagName: captured.tagName,
    textPrefix: captured.textPrefix,
    offsetTopPx: captured.offsetTopPx,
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
  const target = findMatchingBlock(article, anchor)
  const targetRect = target.getBoundingClientRect()
  const delta = targetRect.top - scrollerRect.top - anchor.offsetTopPx
  if (Math.abs(delta) <= 1) return null
  const maxScrollTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
  const rawNext = Math.max(0, scroller.scrollTop + delta)
  const nextScrollTop = maxScrollTop > 0 ? Math.min(rawNext, maxScrollTop) : rawNext
  scroller.scrollTop = nextScrollTop
  return scroller.scrollTop
}
