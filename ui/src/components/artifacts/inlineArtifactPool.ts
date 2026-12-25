// V38 item:660 Inline HTML/SVG Artifact Pool (MAX_ACTIVE_INLINE_FRAMES=3 LRU + 400ms grace)
// & dual-source extraction/deduplication helpers (INV-V38-D07 / INV-V38-D08).
import type { SessionId, ToolReceiptSummary, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { readWorkspaceFileChunked, type HexClient } from '@/transport/client'

export const MAX_ACTIVE_INLINE_FRAMES = 3
export const INLINE_OFFVIEWPORT_GRACE_MS = 400
export const INLINE_ARTIFACT_MAX_BYTES = 2 * 1024 * 1024
export const INLINE_ARTIFACT_HEIGHT_BOUNDS = { min: 140, max: 460, initial: 240, debounceMs: 80, deadbandPx: 6 } as const

export type InlineArtifactKind = 'html' | 'svg'
export type InlinePoolSlotState = 'idle' | 'active' | 'hibernated'
export interface InlineReceiptArtifact {
  id: string; kind: InlineArtifactKind; relPath: string; absPath: string | null; title: string; callId: string
}

interface PoolEntry {
  id: string; visible: boolean; active: boolean; lastUsed: number
  graceTimer: ReturnType<typeof setTimeout> | null; onChange: (state: InlinePoolSlotState) => void
}

const entries = new Map<string, PoolEntry>()
let logicalClock = 0

function clearGrace(e: PoolEntry) {
  if (e.graceTimer !== null) { clearTimeout(e.graceTimer); e.graceTimer = null }
}

function activateEntry(entry: PoolEntry) {
  clearGrace(entry)
  if (entry.active) { entry.lastUsed = ++logicalClock; return }
  const active = [...entries.values()].filter((e) => e.active && e.id !== entry.id).sort((a, b) => a.lastUsed - b.lastUsed)
  while (active.length >= MAX_ACTIVE_INLINE_FRAMES) {
    const victim = active.shift()!
    clearGrace(victim); victim.active = false; victim.onChange('hibernated')
  }
  entry.active = true; entry.lastUsed = ++logicalClock; entry.onChange('active')
}

export const inlineArtifactPool = {
  register(id: string, onChange: (state: InlinePoolSlotState) => void): () => void {
    const prev = entries.get(id)
    if (prev) { clearGrace(prev); prev.onChange = onChange }
    else entries.set(id, { id, visible: false, active: false, lastUsed: 0, graceTimer: null, onChange })
    return () => {
      const cur = entries.get(id)
      if (!cur) return
      clearGrace(cur); cur.active = false; entries.delete(id)
    }
  },
  setVisible(id: string, visible: boolean) {
    const entry = entries.get(id)
    if (!entry) return
    entry.visible = visible
    if (visible) { activateEntry(entry); return }
    if (entry.active && entry.graceTimer === null) {
      entry.graceTimer = setTimeout(() => {
        const cur = entries.get(id)
        if (!cur) return
        cur.graceTimer = null
        if (!cur.visible && cur.active) { cur.active = false; cur.onChange('idle') }
      }, INLINE_OFFVIEWPORT_GRACE_MS)
    }
  },
  promote(id: string) {
    const entry = entries.get(id)
    if (!entry) return
    entry.visible = true; activateEntry(entry)
  },
  release(id: string, nextState: 'idle' | 'hibernated' = 'idle') {
    const entry = entries.get(id)
    if (!entry) return
    clearGrace(entry)
    const wasActive = entry.active
    entry.visible = false; entry.active = false
    if (wasActive || nextState === 'idle') entry.onChange(nextState)
  },
  getActiveIds(): string[] { return [...entries.values()].filter((e) => e.active).map((e) => e.id) },
}

export function resetInlineArtifactPoolForTest() {
  for (const entry of entries.values()) clearGrace(entry)
  entries.clear(); logicalClock = 0
}

export function inlineContentFingerprint(kind: InlineArtifactKind, content: string): string {
  const norm = content.replace(/\r\n?/g, '\n').trim()
  let h1 = 0x811c9dc5
  let h2 = 0x01000193
  for (let i = 0; i < norm.length; i += 1) {
    const c = norm.charCodeAt(i)
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0
  }
  return `${kind}:${norm.length}:${h1.toString(16)}:${h2.toString(16)}`
}

const WRITE_TOOLS = new Set(['apply_patch', 'native_write', 'write_file'])
const EXT_RE = /\.(html?|svg)$/i
const FENCE_RE = /(?:^|\n)[ \t]*(```+|~~~+)[ \t]*([^\s`~]*)[ \t]*\n([\s\S]*?)\n[ \t]*\1[ \t]*(?=\n|$)/g
const utf8Enc = new TextEncoder()

export function extractReceiptInlineArtifacts(receipts: readonly ToolReceiptSummary[], prefix: string): InlineReceiptArtifact[] {
  const byPath = new Map<string, InlineReceiptArtifact>()
  for (const r of receipts) {
    if (r.status !== 'committed' || (!WRITE_TOOLS.has(r.tool_name) && r.payload?.kind !== 'file_edit')) continue
    const raw = r.payload?.kind === 'file_edit' ? r.payload.path : r.affected_target
    const cleaned = raw?.trim().replace(/(?:\s*\[[^\]]*\])+\s*$/, '').replace(/^(?:edit|write)\s+/i, '').trim() ?? ''
    if (!cleaned || !EXT_RE.test(cleaned)) continue
    const kind: InlineArtifactKind = /\.svg$/i.test(cleaned) ? 'svg' : 'html'
    const key = `${kind}:${cleaned.toLowerCase()}`
    const segs = cleaned.split('/').filter(Boolean)
    byPath.set(key, {
      id: `${prefix}:receipt:${key}`, kind, relPath: cleaned, absPath: cleaned.startsWith('/') ? cleaned : null,
      title: segs.length >= 2 ? `${segs[segs.length - 2]}/${segs[segs.length - 1]}` : cleaned, callId: r.call_id,
    })
  }
  return [...byPath.values()]
}

export function extractMarkdownInlineFingerprints(markdown: string): Set<string> {
  const set = new Set<string>()
  FENCE_RE.lastIndex = 0
  for (let m = FENCE_RE.exec(markdown); m !== null; m = FENCE_RE.exec(markdown)) {
    const lang = (m[2] ?? '').trim().toLowerCase()
    const body = (m[3] ?? '').replace(/\n$/, '')
    const kind: InlineArtifactKind | null = lang === 'html' || lang === 'htm' ? 'html' : lang === 'svg' || ((!lang || lang === 'xml') && /^\s*<svg[\s>]/i.test(body)) ? 'svg' : null
    if (kind && utf8Enc.encode(body).byteLength <= INLINE_ARTIFACT_MAX_BYTES) set.add(inlineContentFingerprint(kind, body))
  }
  return set
}

export function extractInlineArtifactTitle(kind: InlineArtifactKind, content: string, fallback: string): string {
  const t = /<title[^>]*>([^<]{1,80})<\/title>/i.exec(content)?.[1]?.trim()
  return t || (kind === 'html' ? (/^\s*<!--\s*([^\r\n-]{2,64})\s*-->/.exec(content)?.[1]?.trim() ?? fallback) : fallback)
}

export function needsDarkModeLightCanvas(kind: InlineArtifactKind, content: string): boolean {
  if (kind !== 'svg' || !/<svg\b/i.test(content) || /prefers-color-scheme|data-theme|background(?:-color)?\s*:/i.test(content)) return false
  return !/<rect[^>]+width\s*=\s*["']100%["'][^>]+fill\s*=\s*["'](?!none|transparent)/i.test(content)
}

export async function readInlineReceiptContent(
  client: HexClient,
  opts: { absPath: string | null; relPath: string | null; sessionId: SessionId | null; workspaceScopeId: WorkspaceScopeId | null; isStillValid: () => boolean },
): Promise<{ text: string | null; errorKey: 'inlineLoadFailed' | 'inlineTooLarge' | null }> {
  try {
    const text = opts.absPath && client.readLocalPreviewFile
      ? (await client.readLocalPreviewFile(opts.absPath)).content_utf8
      : opts.relPath && opts.sessionId && opts.workspaceScopeId
        ? (await readWorkspaceFileChunked(client, opts.sessionId, opts.workspaceScopeId, opts.relPath, opts.isStillValid))?.contentUtf8 ?? null
        : null
    if (text === null) return { text: null, errorKey: 'inlineLoadFailed' }
    if (utf8Enc.encode(text).byteLength > INLINE_ARTIFACT_MAX_BYTES) return { text: null, errorKey: 'inlineTooLarge' }
    return { text, errorKey: null }
  } catch {
    return { text: null, errorKey: 'inlineLoadFailed' }
  }
}
