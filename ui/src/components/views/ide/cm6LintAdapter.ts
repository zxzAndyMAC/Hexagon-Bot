// Pure CodeMirror 6 lint adapter for WorkspaceDiagnostics (`@codemirror/lint`).
// CRITICAL LAZY BOUNDARY: MUST ONLY be imported from the lazy CM6 chunk (`Cm6CodeSurface.tsx`)
// so `@codemirror/lint` never enters the main `index-*.js` bundle (`INDEX_CM6_LEZER_HITS=0`).
import type { Extension, Text } from '@codemirror/state'
import { linter, type Diagnostic } from '@codemirror/lint'
import type { WorkspaceDiagSeverity, WorkspaceDiagnosticEntry } from '@hexagon/protocol-ts'

function clampInt(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min
  return Math.max(min, Math.min(max, Math.trunc(value)))
}

function mapSeverity(severity?: WorkspaceDiagSeverity): Diagnostic['severity'] {
  if (severity === 'warning') return 'warning'
  if (severity === 'info' || severity === 'hint') return 'info'
  return 'error'
}

function lineColToOffset(doc: Text, rawLine: number, rawCol: number): number {
  if (doc.lines === 0 || doc.length === 0) return 0
  const lineNo = clampInt(rawLine, 1, doc.lines)
  const lineObj = doc.line(lineNo)
  const colOffset = clampInt(rawCol - 1, 0, lineObj.length)
  return clampInt(lineObj.from + colOffset, 0, doc.length)
}

/**
 * Converts plain `WorkspaceDiagnosticEntry[]` for the active document into `@codemirror/lint`
 * `Diagnostic[]` with strict `[0, doc.length]` clamping so out-of-range coordinates never throw.
 */
export function mapDiagnosticsToCm6(
  doc: Text,
  entries: readonly WorkspaceDiagnosticEntry[],
): Diagnostic[] {
  if (!entries || entries.length === 0) return []
  const maxPos = doc.length
  const out: Diagnostic[] = []

  for (const entry of entries) {
    const from = lineColToOffset(doc, entry.line, entry.column)
    let to: number
    if (entry.end_line != null && entry.end_column != null) {
      to = lineColToOffset(doc, entry.end_line, entry.end_column)
    } else if (entry.end_line != null) {
      const endLineNo = clampInt(entry.end_line, 1, Math.max(1, doc.lines))
      to = doc.lines > 0 ? clampInt(doc.line(endLineNo).to, 0, maxPos) : 0
    } else if (doc.lines > 0) {
      const lineNo = clampInt(entry.line, 1, doc.lines)
      const lineTo = doc.line(lineNo).to
      to = clampInt(Math.min(lineTo, from + 1), from, maxPos)
    } else {
      to = from
    }

    if (to < from) to = from
    const clampedFrom = clampInt(from, 0, maxPos)
    const clampedTo = clampInt(to, clampedFrom, maxPos)
    const source = entry.code
      ? `${entry.toolchain ?? 'other'} (${entry.code})`
      : (entry.toolchain ?? 'other')

    out.push({
      from: clampedFrom,
      to: clampedTo,
      severity: mapSeverity(entry.severity),
      source,
      message: entry.message,
    })
  }

  return out
}

/**
 * Creates a zero-delay CM6 linter extension backed by the latest workspace diagnostic entries.
 * B7: Always returns an active `linter(...)` source (never `linter(null)`) so clearing diagnostics
 * to `[]` dispatches `setDiagnostics(state, [])` and wipes existing squiggles & gutter markers.
 */
export function createWorkspaceDiagnosticsLinter(
  entries: readonly WorkspaceDiagnosticEntry[],
): Extension {
  const snapshot = entries && entries.length > 0 ? [...entries] : []
  return linter(
    (view) => (snapshot.length === 0 ? [] : mapDiagnosticsToCm6(view.state.doc, snapshot)),
    { delay: 0 },
  )
}
