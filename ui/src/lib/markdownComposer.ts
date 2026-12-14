// Pure Markdown composer transformation, fence auto-completion, and long-paste collapse helpers.
// Zero external dependencies; designed for deterministic unit and UI behavioral testing.

export const LONG_PASTE_MIN_LINES = 15
export const LONG_PASTE_MIN_CHARS = 1500

export interface TextEditResult {
  value: string
  selectionStart: number
  selectionEnd: number
}

export interface PastedSnippet {
  id: string
  text: string
  lineCount: number
  charCount: number
  isCode: boolean
  createdAt: number
}

export interface PasteMetrics {
  normalized: string
  lineCount: number
  charCount: number
}

function clamp(n: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, n))
}

function countLeadingChar(text: string, ch: string): number {
  let count = 0
  while (count < text.length && text[count] === ch) {
    count += 1
  }
  return count
}

function countTrailingChar(text: string, ch: string): number {
  let count = 0
  while (count < text.length && text[text.length - 1 - count] === ch) {
    count += 1
  }
  return count
}

function countCharBefore(text: string, index: number, ch: string): number {
  let count = 0
  let i = index - 1
  while (i >= 0 && text[i] === ch) {
    count += 1
    i -= 1
  }
  return count
}

function countCharAt(text: string, index: number, ch: string): number {
  let count = 0
  let i = index
  while (i < text.length && text[i] === ch) {
    count += 1
    i += 1
  }
  return count
}

/**
 * Toggles Markdown inline bold (`**`) or italic (`*`) formatting around the current selection.
 * Distinguishes single `*` (odd consecutive star count) from `**` (bold) so toggling italic
 * inside bold (e.g. `**hello**` <-> `***hello***`) never misfires.
 */
export function toggleWrapSelection(
  text: string,
  selStart: number,
  selEnd: number,
  wrapper: '**' | '*',
): TextEditResult {
  const start = clamp(selStart, 0, text.length)
  const end = clamp(selEnd, start, text.length)
  const selected = text.slice(start, end)
  const wLen = wrapper.length

  const wrappedAround =
    wrapper === '**'
      ? start >= 2 &&
        end + 2 <= text.length &&
        text.slice(start - 2, start) === '**' &&
        text.slice(end, end + 2) === '**'
      : countCharBefore(text, start, '*') % 2 === 1 && countCharAt(text, end, '*') % 2 === 1

  if (wrappedAround) {
    const value = text.slice(0, start - wLen) + selected + text.slice(end + wLen)
    return {
      value,
      selectionStart: start - wLen,
      selectionEnd: end - wLen,
    }
  }

  const wrappedInside =
    selected.length >= wLen * 2 &&
    (wrapper === '**'
      ? selected.startsWith('**') && selected.endsWith('**')
      : countLeadingChar(selected, '*') % 2 === 1 && countTrailingChar(selected, '*') % 2 === 1)

  if (wrappedInside) {
    const inner = selected.slice(wLen, selected.length - wLen)
    const value = text.slice(0, start) + inner + text.slice(end)
    return {
      value,
      selectionStart: start,
      selectionEnd: start + inner.length,
    }
  }

  const value = text.slice(0, start) + wrapper + selected + wrapper + text.slice(end)
  return {
    value,
    selectionStart: start + wLen,
    selectionEnd: end + wLen,
  }
}

const FENCE_OPEN_BEFORE_RE = /```[^\n]*\n$/
const FENCE_CLOSE_AFTER_RE = /^\n```/
const FENCE_WRAPPED_SELECTION_RE = /^```[^\n]*\n([\s\S]*)\n```$/

/**
 * Toggles inline code (`` `...` ``) for single-line / collapsed selections,
 * or fenced code blocks (```` ```\n...\n``` ````) when the selection spans multiple lines.
 */
export function toggleCodeFormatting(
  text: string,
  selStart: number,
  selEnd: number,
): TextEditResult {
  const start = clamp(selStart, 0, text.length)
  const end = clamp(selEnd, start, text.length)
  const selected = text.slice(start, end)

  if (selected.includes('\n')) {
    const innerMatch = FENCE_WRAPPED_SELECTION_RE.exec(selected)
    if (innerMatch) {
      const inner = innerMatch[1]
      const value = text.slice(0, start) + inner + text.slice(end)
      return {
        value,
        selectionStart: start,
        selectionEnd: start + inner.length,
      }
    }

    const beforeSlice = text.slice(0, start)
    const afterSlice = text.slice(end)
    const beforeMatch = FENCE_OPEN_BEFORE_RE.exec(beforeSlice)
    const afterMatch = FENCE_CLOSE_AFTER_RE.exec(afterSlice)
    if (beforeMatch && afterMatch) {
      const prefixLen = beforeMatch[0].length
      const suffixLen = afterMatch[0].length
      const value =
        text.slice(0, start - prefixLen) + selected + text.slice(end + suffixLen)
      return {
        value,
        selectionStart: start - prefixLen,
        selectionEnd: end - prefixLen,
      }
    }

    const prefix = '```\n'
    const suffix = '\n```'
    const value = text.slice(0, start) + prefix + selected + suffix + text.slice(end)
    return {
      value,
      selectionStart: start + prefix.length,
      selectionEnd: start + prefix.length + selected.length,
    }
  }

  // Single-line or collapsed selection: toggle inline code backticks without colliding with ``` fences.
  const wrappedAround =
    start >= 1 &&
    end + 1 <= text.length &&
    text[start - 1] === '`' &&
    text[end] === '`' &&
    countCharBefore(text, start, '`') === 1 &&
    countCharAt(text, end, '`') === 1

  if (wrappedAround) {
    const value = text.slice(0, start - 1) + selected + text.slice(end + 1)
    return {
      value,
      selectionStart: start - 1,
      selectionEnd: end - 1,
    }
  }

  if (
    selected.length >= 2 &&
    selected.startsWith('`') &&
    selected.endsWith('`') &&
    countLeadingChar(selected, '`') === 1 &&
    countTrailingChar(selected, '`') === 1
  ) {
    const inner = selected.slice(1, -1)
    const value = text.slice(0, start) + inner + text.slice(end)
    return {
      value,
      selectionStart: start,
      selectionEnd: start + inner.length,
    }
  }

  const value = text.slice(0, start) + '`' + selected + '`' + text.slice(end)
  return {
    value,
    selectionStart: start + 1,
    selectionEnd: end + 1,
  }
}

const OPENING_FENCE_LINE_RE = /^```([a-zA-Z0-9_+-]*)$/
const ANY_FENCE_LINE_RE = /^ {0,3}```/

/**
 * When pressing Enter right after a line-start opening fence (```` ``` ```` or ```` ```lang ````),
 * inserts `\n\n```` ` and places the caret on the blank middle line—strictly when:
 * 1) selection is collapsed at the end of the current line,
 * 2) prior fence lines in the document are EVEN (opening a new block, not closing one),
 * 3) the immediately following line is not already a closing fence (` ``` `).
 */
export function tryAutoCompleteCodeFenceOnEnter(
  text: string,
  selStart: number,
  selEnd: number,
): TextEditResult | null {
  if (selStart !== selEnd) return null
  if (selStart < 0 || selStart > text.length) return null

  const lineStart = text.lastIndexOf('\n', selStart - 1) + 1
  const nextNewlineIdx = text.indexOf('\n', selStart)
  const lineEnd = nextNewlineIdx === -1 ? text.length : nextNewlineIdx
  if (selStart !== lineEnd) return null

  const currentLine = text.slice(lineStart, selStart)
  if (!OPENING_FENCE_LINE_RE.test(currentLine)) return null

  let priorFenceCount = 0
  if (lineStart > 0) {
    const priorLines = text.slice(0, lineStart - 1).split(/\r?\n/)
    for (const line of priorLines) {
      if (ANY_FENCE_LINE_RE.test(line)) {
        priorFenceCount += 1
      }
    }
  }
  if (priorFenceCount % 2 !== 0) return null

  if (nextNewlineIdx !== -1) {
    const afterNextNl = text.indexOf('\n', nextNewlineIdx + 1)
    const nextLine =
      afterNextNl === -1
        ? text.slice(nextNewlineIdx + 1)
        : text.slice(nextNewlineIdx + 1, afterNextNl)
    if (nextLine.trim() === '```') return null
  }

  const insertion = '\n\n```'
  const value = text.slice(0, selStart) + insertion + text.slice(selStart)
  const nextCaret = selStart + 1
  return {
    value,
    selectionStart: nextCaret,
    selectionEnd: nextCaret,
  }
}

export function normalizeLineEndings(text: string): string {
  return text.replace(/\r\n?/g, '\n')
}

export function getPasteMetrics(text: string): PasteMetrics {
  const normalized = normalizeLineEndings(text)
  const lineCount = normalized.length === 0 ? 0 : normalized.split('\n').length
  return {
    normalized,
    lineCount,
    charCount: normalized.length,
  }
}

/**
 * Returns true strictly when normalized paste has >= 15 lines OR >= 1,500 characters.
 * Short pastes MUST pass through natively into the textarea without collapsing.
 */
export function shouldCollapsePaste(text: string): boolean {
  const { lineCount, charCount } = getPasteMetrics(text)
  return lineCount >= LONG_PASTE_MIN_LINES || charCount >= LONG_PASTE_MIN_CHARS
}

const CODE_KEYWORD_RE =
  /\b(?:fn|function|const|let|var|import|export|impl|pub|struct|enum|trait|class|def|return|async|await|interface|type|package|SELECT|FROM|WHERE)\b/
const CODE_SYNTAX_RE = /(?:=>|->|::|\{\s*$|\}\s*$|;\s*$|^```|^\s*(?:#include|#!\/))/m

/** Lightweight heuristic solely for choosing the paste capsule label ("Code snippet" vs "Pasted text"). */
export function isLikelyCodeSnippet(text: string): boolean {
  const normalized = normalizeLineEndings(text)
  let score = 0
  if (CODE_KEYWORD_RE.test(normalized)) score += 1
  if (CODE_SYNTAX_RE.test(normalized)) score += 1
  const lines = normalized.split('\n')
  const codeishLines = lines.filter(
    (line) => /^[\t ]{2,}\S/.test(line) || /[{}();=<>[\]]/.test(line),
  ).length
  if (lines.length > 0 && codeishLines / lines.length >= 0.35) score += 1
  return score >= 2
}

/** Losslessly combines the composer text draft and any collapsed pasted snippets for preview/send. */
export function composeOutgoingMessage(
  draft: string,
  pastedSnippets: readonly Pick<PastedSnippet, 'text'>[],
): string {
  const parts: string[] = []
  const trimmedEndDraft = draft.trimEnd()
  if (trimmedEndDraft.trim().length > 0) {
    parts.push(trimmedEndDraft)
  }
  for (const snippet of pastedSnippets) {
    if (snippet.text.length > 0) {
      parts.push(snippet.text)
    }
  }
  return parts.join('\n\n')
}

/** Expands a collapsed paste snippet cleanly back into the textarea draft. */
export function expandSnippetIntoDraft(
  draft: string,
  snippetText: string,
  selStart?: number | null,
  selEnd?: number | null,
): TextEditResult {
  if (draft.length === 0) {
    return {
      value: snippetText,
      selectionStart: snippetText.length,
      selectionEnd: snippetText.length,
    }
  }

  if (selStart != null && selEnd != null && selStart >= 0 && selStart <= draft.length) {
    const start = clamp(selStart, 0, draft.length)
    const end = clamp(selEnd, start, draft.length)
    const needsLeadingNewline = start > 0 && draft[start - 1] !== '\n' && end === draft.length
    const prefix = needsLeadingNewline ? '\n' : ''
    const value = draft.slice(0, start) + prefix + snippetText + draft.slice(end)
    const caret = start + prefix.length + snippetText.length
    return {
      value,
      selectionStart: caret,
      selectionEnd: caret,
    }
  }

  const separator = draft.endsWith('\n') ? '' : '\n'
  const value = `${draft}${separator}${snippetText}`
  return {
    value,
    selectionStart: value.length,
    selectionEnd: value.length,
  }
}
