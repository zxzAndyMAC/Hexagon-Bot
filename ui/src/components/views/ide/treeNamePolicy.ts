// Pure workspace file-tree path & inline entry name validation helpers (aligned with desktop files.rs:71-147).
import { measureUtf8ByteLengthRange } from './largeFileGuard'

const MAX_SEGMENT_UTF8_BYTES = 255

export function isProtectedTreeRelPath(relPath: string): boolean {
  const normalized = relPath.trim().replace(/^\/+|\/+$/g, '')
  if (!normalized || normalized === '.' || normalized === '..') return true
  const segs = normalized.split('/')
  return segs.some((s) => s.toLowerCase() === '.git')
}

export type InlineNameValidationError =
  | 'empty'
  | 'invalid_chars'
  | 'protected'
  | 'duplicate'

function hasForbiddenTreeChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    // C0 controls (0x00..0x1f), DEL (0x7f), C1 controls (0x80..0x9f), colon ':', BOM, bidi/zero-width marks
    if (
      code <= 0x1f ||
      (code >= 0x7f && code <= 0x9f) ||
      code === 0x3a ||
      code === 0xfeff ||
      (code >= 0x200b && code <= 0x200f) ||
      (code >= 0x202a && code <= 0x202e) ||
      (code >= 0x2066 && code <= 0x2069)
    ) {
      return true
    }
  }
  return false
}

export function validateInlineEntryName(
  raw: string,
  siblingNames: readonly string[],
  originalName?: string,
): { ok: true; name: string } | { ok: false; error: InlineNameValidationError } {
  const name = raw.trim()
  if (!name) return { ok: false, error: 'empty' }
  if (
    name === '.' ||
    name === '..' ||
    name.includes('/') ||
    name.includes('\\') ||
    name.includes('..') ||
    hasForbiddenTreeChar(name) ||
    measureUtf8ByteLengthRange(name, 0, name.length) > MAX_SEGMENT_UTF8_BYTES
  ) {
    return { ok: false, error: 'invalid_chars' }
  }
  if (name.toLowerCase() === '.git') {
    return { ok: false, error: 'protected' }
  }
  const lower = name.toLowerCase()
  const origLower = originalName?.trim().toLowerCase()
  if (lower !== origLower && siblingNames.some((s) => s.toLowerCase() === lower)) {
    return { ok: false, error: 'duplicate' }
  }
  return { ok: true, name }
}
