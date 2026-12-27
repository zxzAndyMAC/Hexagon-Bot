const graphemeSegmenter =
  typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
    : null

const LEADING_EMOJI_RE =
  /^(?:\p{Extended_Pictographic}(?:\uFE0F|\uFE0E)?(?:\u200D\p{Extended_Pictographic}(?:\uFE0F|\uFE0E)?)*[\s\u200B]*)+/u

/** Returns the first visual grapheme cluster without splitting UTF-16 surrogate pairs. */
export function firstGrapheme(name: string, fallback = '?'): string {
  const trimmed = name.trim()
  if (!trimmed) return fallback
  if (graphemeSegmenter) {
    const first = graphemeSegmenter.segment(trimmed)[Symbol.iterator]().next()
    if (!first.done && first.value.segment) return first.value.segment
  }
  return Array.from(trimmed)[0] ?? fallback
}

/**
 * Strips leading Emoji prefixes from a display name shown next to an avatar that already renders
 * that Emoji, preventing doubled Emoji rendering (e.g. `🦊 🦊 Architect` -> `🦊 Architect`).
 * Keeps the original trimmed name if stripping would leave an empty string.
 */
export function stripLeadingEmoji(name: string): string {
  const trimmed = name.trim()
  if (!trimmed) return ''
  const stripped = trimmed.replace(LEADING_EMOJI_RE, '').trim()
  return stripped.length > 0 ? stripped : trimmed
}
