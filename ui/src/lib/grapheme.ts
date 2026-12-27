const graphemeSegmenter =
  typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
    : null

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
