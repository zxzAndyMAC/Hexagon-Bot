// INV-V38-IDE-01: O(N) large-file and long-line pre-scan guardrail before CM6 EditorState creation.
// Prevents WKWebView stalls on > 512 KiB files or > 16 KiB single-line UTF-8 lines (e.g. 2 MiB JSON or 6k-char CJK).

export const LARGE_FILE_MAX_BYTES = 512 * 1024 // 512 KiB
export const LARGE_FILE_MAX_LINE_CHARS = 16 * 1024 // 16 KiB UTF-8 bytes
const MAX_SAFE_THREE_BYTE_CODE_UNITS = Math.floor(LARGE_FILE_MAX_LINE_CHARS / 3) // 5,461

export type LargeFileGuardReason = 'none' | 'file_size' | 'long_line' | 'both'

export interface LargeFileGuardResult {
  active: boolean
  reason: LargeFileGuardReason
  byteLength: number
  maxLineLength: number
  elapsedMs: number
}

/** Zero-allocation exact UTF-8 byte length counter over a UTF-16 string slice `[start, end)`. */
export function measureUtf8ByteLengthRange(text: string, start: number, end: number): number {
  let bytes = 0
  for (let i = start; i < end; i += 1) {
    const code = text.charCodeAt(i)
    if (code < 0x80) {
      bytes += 1
    } else if (code < 0x800) {
      bytes += 2
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < end) {
      const next = text.charCodeAt(i + 1)
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4
        i += 1
      } else {
        bytes += 3
      }
    } else {
      bytes += 3
    }
  }
  return bytes
}

/**
 * Single-pass O(N) scan with zero string splitting or buffer allocation.
 * Strips optional `\r` before `\n` and measures exact UTF-8 single-line bytes when code-unit length
 * falls in `(5461, 16384]`. Triggers plain-text + word-wrap-off mode when `byteLength > 512 KiB`
 * OR any single line exceeds `16 KiB` UTF-8 bytes.
 */
export function inspectLargeFileGuard(
  text: string,
  knownByteLength?: number,
): LargeFileGuardResult {
  const start = typeof performance !== 'undefined' ? performance.now() : Date.now()
  let maxLineLength = 0
  let pos = 0
  const len = text.length

  while (pos <= len) {
    const nl = text.indexOf('\n', pos)
    const rawEnd = nl === -1 ? len : nl
    const lineEnd =
      nl !== -1 && rawEnd > pos && text.charCodeAt(rawEnd - 1) === 0x0d ? rawEnd - 1 : rawEnd
    const cuLen = lineEnd - pos

    let lineBytes: number
    if (cuLen > LARGE_FILE_MAX_LINE_CHARS) {
      // Fast path: UTF-8 byte length is always >= UTF-16 code-unit length, so already > 16 KiB.
      lineBytes = cuLen
    } else if (cuLen <= MAX_SAFE_THREE_BYTE_CODE_UNITS) {
      // Fast path: even 3-byte BMP chars (<= 5,461 * 3 = 16,383 B) cannot exceed 16 KiB.
      lineBytes = cuLen
    } else {
      lineBytes = measureUtf8ByteLengthRange(text, pos, lineEnd)
    }
    if (lineBytes > maxLineLength) maxLineLength = lineBytes

    if (nl === -1) break
    pos = nl + 1
  }

  let byteLength: number
  if (knownByteLength !== undefined) {
    byteLength = knownByteLength
  } else if (len > LARGE_FILE_MAX_BYTES) {
    byteLength = len
  } else if (len > Math.floor(LARGE_FILE_MAX_BYTES / 3)) {
    byteLength = measureUtf8ByteLengthRange(text, 0, len)
  } else {
    byteLength = len
  }

  const exceedsSize = byteLength > LARGE_FILE_MAX_BYTES
  const exceedsLine = maxLineLength > LARGE_FILE_MAX_LINE_CHARS
  const reason: LargeFileGuardReason =
    exceedsSize && exceedsLine
      ? 'both'
      : exceedsSize
        ? 'file_size'
        : exceedsLine
          ? 'long_line'
          : 'none'
  const end = typeof performance !== 'undefined' ? performance.now() : Date.now()

  return {
    active: exceedsSize || exceedsLine,
    reason,
    byteLength,
    maxLineLength,
    elapsedMs: Math.max(0, end - start),
  }
}
