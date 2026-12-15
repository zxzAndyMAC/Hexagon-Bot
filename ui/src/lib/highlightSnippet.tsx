// Pure UTF-16 TextHighlightRange React node renderer (zero raw HTML injection).
import { Fragment, type ReactNode } from 'react'
import type { TextHighlightRange } from '@hexagon/protocol-ts'

/**
 * Safely slices `snippet` by half-open UTF-16 `TextHighlightRange` intervals into React nodes.
 * Clamps bounds, sorts, merges overlapping ranges, and NEVER uses raw HTML injection.
 */
export function renderHighlightedSnippet(snippet: string, ranges: TextHighlightRange[]): ReactNode {
  if (!snippet || !ranges || ranges.length === 0) return snippet
  const clamped = ranges
    .map((r) => ({
      start: Math.max(0, Math.min(snippet.length, Math.trunc(r.start_utf16))),
      end: Math.max(0, Math.min(snippet.length, Math.trunc(r.end_utf16))),
    }))
    .filter((r) => r.start < r.end)
    .sort((a, b) => a.start - b.start || a.end - b.end)

  if (clamped.length === 0) return snippet

  const merged: { start: number; end: number }[] = []
  for (const r of clamped) {
    const prev = merged[merged.length - 1]
    if (prev && r.start <= prev.end) {
      prev.end = Math.max(prev.end, r.end)
    } else {
      merged.push({ ...r })
    }
  }

  const nodes: ReactNode[] = []
  let cursor = 0
  for (let i = 0; i < merged.length; i += 1) {
    const { start, end } = merged[i]
    if (start > cursor) {
      nodes.push(<Fragment key={`t-${i}`}>{snippet.slice(cursor, start)}</Fragment>)
    }
    nodes.push(
      <mark
        key={`m-${i}`}
        className="rounded-[3px] bg-hover-2 px-0.5 font-semibold text-ink ring-1 ring-line-strong"
      >
        {snippet.slice(start, end)}
      </mark>,
    )
    cursor = end
  }
  if (cursor < snippet.length) {
    nodes.push(<Fragment key="t-end">{snippet.slice(cursor)}</Fragment>)
  }
  return nodes
}
