// V38 item:660 + D16.3 Inline HTML/SVG Artifact Pool (MAX_ACTIVE_INLINE_FRAMES=2 LRU, 800ms grace, 30s idle hibernation)
// & dual-source extraction/deduplication helpers (INV-V38-D07 / INV-V38-D08 / INV-V48-SEC7-07).
import type { SessionId, ToolReceiptSummary, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { readWorkspaceFileChunked, type HexClient } from '@/transport/client'

export const MAX_ACTIVE_INLINE_FRAMES = 2
export const INLINE_OFFVIEWPORT_GRACE_MS = 800
export const INLINE_IDLE_HIBERNATE_MS = 30_000
export const INLINE_ARTIFACT_MAX_BYTES = 2 * 1024 * 1024
export const INLINE_ARTIFACT_HEIGHT_BOUNDS = { min: 140, max: 460, initial: 240, debounceMs: 80, deadbandPx: 6 } as const

/**
 * D2.4 Interactive SVG Iron Red Line:
 * Returns true if SVG markup contains `<script` or inline `on*=` event handler attributes,
 * requiring sandboxed `hex-artifact://` iframe execution instead of the static `<img>` fast path.
 */
export function isInteractiveSvgMarkup(markup: string): boolean {
  return /<script\b/i.test(markup) || /\bon[a-z]+\s*=/i.test(markup)
}

export type InlineArtifactKind = 'html' | 'svg'
export type InlinePoolSlotState = 'idle' | 'active' | 'hibernated'
export interface InlineReceiptArtifact {
  id: string; kind: InlineArtifactKind; relPath: string; absPath: string | null; title: string; callId: string
}

interface PoolEntry {
  id: string; sessionId: SessionId | null; visible: boolean; active: boolean; lastUsed: number
  graceTimer: ReturnType<typeof setTimeout> | null; onChange: (state: InlinePoolSlotState) => void
}

const entries = new Map<string, PoolEntry>()
const hoveredIds = new Set<string>()
let logicalClock = 0
let idleTimer: ReturnType<typeof setTimeout> | null = null
let activityListenersBound = false

const ACTIVITY_EVENTS = ['pointerdown', 'pointermove', 'keydown', 'wheel', 'scroll'] as const

function clearGrace(e: PoolEntry) {
  if (e.graceTimer !== null) { clearTimeout(e.graceTimer); e.graceTimer = null }
}

function clearIdleTimer() {
  if (idleTimer !== null) {
    clearTimeout(idleTimer)
    idleTimer = null
  }
}

function hasAnyActiveEntry(): boolean {
  for (const entry of entries.values()) {
    if (entry.active) return true
  }
  return false
}

function onHostActivity() {
  if (!hasAnyActiveEntry() || hoveredIds.size > 0) return
  armIdleTimer()
}

function bindActivityListeners() {
  if (activityListenersBound || typeof window === 'undefined') return
  activityListenersBound = true
  for (const ev of ACTIVITY_EVENTS) {
    window.addEventListener(ev, onHostActivity, { passive: true, capture: true })
  }
}

function unbindActivityListeners() {
  if (!activityListenersBound || typeof window === 'undefined') return
  activityListenersBound = false
  for (const ev of ACTIVITY_EVENTS) {
    window.removeEventListener(ev, onHostActivity, { capture: true })
  }
}

function armIdleTimer() {
  clearIdleTimer()
  if (!hasAnyActiveEntry() || hoveredIds.size > 0) return
  idleTimer = setTimeout(() => {
    idleTimer = null
    if (hoveredIds.size === 0 && hasAnyActiveEntry()) {
      inlineArtifactPool.hibernateAll()
    }
  }, INLINE_IDLE_HIBERNATE_MS)
}

function syncIdleGovernance(resetTimer = false) {
  for (const id of [...hoveredIds]) {
    if (!entries.get(id)?.active) hoveredIds.delete(id)
  }
  if (!hasAnyActiveEntry()) {
    hoveredIds.clear()
    clearIdleTimer()
    unbindActivityListeners()
    return
  }
  bindActivityListeners()
  if (hoveredIds.size > 0) {
    clearIdleTimer()
  } else if (resetTimer || idleTimer === null) {
    armIdleTimer()
  }
}

function activateEntry(entry: PoolEntry) {
  clearGrace(entry)
  if (entry.active) {
    entry.lastUsed = ++logicalClock
    syncIdleGovernance(true)
    return
  }
  const active = [...entries.values()].filter((e) => e.active && e.id !== entry.id).sort((a, b) => a.lastUsed - b.lastUsed)
  while (active.length >= MAX_ACTIVE_INLINE_FRAMES) {
    const victim = active.shift()!
    clearGrace(victim)
    hoveredIds.delete(victim.id)
    victim.active = false
    victim.onChange('hibernated')
  }
  entry.active = true
  entry.lastUsed = ++logicalClock
  entry.onChange('active')
  syncIdleGovernance(true)
}

export const inlineArtifactPool = {
  register(
    id: string,
    onChange: (state: InlinePoolSlotState) => void,
    sessionId: SessionId | null = null,
  ): () => void {
    const prev = entries.get(id)
    if (prev) {
      clearGrace(prev)
      prev.onChange = onChange
      prev.sessionId = sessionId
    } else {
      entries.set(id, { id, sessionId, visible: false, active: false, lastUsed: 0, graceTimer: null, onChange })
    }
    return () => {
      const cur = entries.get(id)
      if (!cur) return
      clearGrace(cur)
      hoveredIds.delete(id)
      cur.active = false
      entries.delete(id)
      syncIdleGovernance(false)
    }
  },
  setVisible(id: string, visible: boolean) {
    const entry = entries.get(id)
    if (!entry) return
    entry.visible = visible
    if (visible) { activateEntry(entry); return }
    // D16.3: Bounded offscreen grace hibernation (800ms) so scrolled-off iframes release WebContent memory.
    if (entry.active && entry.graceTimer === null) {
      entry.graceTimer = setTimeout(() => {
        entry.graceTimer = null
        if (!entry.visible && entry.active) {
          hoveredIds.delete(entry.id)
          entry.active = false
          entry.onChange('hibernated')
          syncIdleGovernance(false)
        }
      }, INLINE_OFFVIEWPORT_GRACE_MS)
    }
  },
  setHoveringActiveFrame(id: string, hovering: boolean) {
    if (hovering && entries.get(id)?.active) {
      hoveredIds.add(id)
    } else {
      hoveredIds.delete(id)
    }
    syncIdleGovernance(false)
  },
  noteActivity() {
    if (!hasAnyActiveEntry() || hoveredIds.size > 0) return
    armIdleTimer()
  },
  hibernateAll() {
    hoveredIds.clear()
    clearIdleTimer()
    unbindActivityListeners()
    for (const entry of entries.values()) {
      clearGrace(entry)
      const wasActive = entry.active
      entry.visible = false
      entry.active = false
      if (wasActive) entry.onChange('hibernated')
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
    hoveredIds.delete(id)
    const wasActive = entry.active
    entry.visible = false; entry.active = false
    if (wasActive || nextState === 'idle') entry.onChange(nextState)
    syncIdleGovernance(false)
  },
  releaseSession(sessionId: SessionId | null) {
    if (!sessionId) return
    for (const entry of entries.values()) {
      if (entry.sessionId === sessionId) {
        clearGrace(entry)
        hoveredIds.delete(entry.id)
        const wasActive = entry.active
        entry.visible = false
        entry.active = false
        if (wasActive) entry.onChange('idle')
      }
    }
    syncIdleGovernance(false)
  },
  getActiveIds(): string[] { return [...entries.values()].filter((e) => e.active).map((e) => e.id) },
}

export function resetInlineArtifactPoolForTest() {
  for (const entry of entries.values()) clearGrace(entry)
  entries.clear()
  hoveredIds.clear()
  clearIdleTimer()
  unbindActivityListeners()
  logicalClock = 0
}

if (typeof document !== 'undefined') {
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') {
      inlineArtifactPool.hibernateAll()
    }
  })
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
const SVG_SOURCE_START_RE = /^\s*(?:<\?xml[\s\S]*?\?>\s*)?(?:<!DOCTYPE\s+svg\b[^>]*>\s*)?(?:<!--[\s\S]*?-->\s*)*<svg[\s>]/i
const SVG_LANG_RE = /^(?:svg|svg\+xml|image\/svg\+xml)$/i
const utf8Enc = new TextEncoder()

export function isSvgSourceContent(code: string): boolean {
  return SVG_SOURCE_START_RE.test(code)
}

function chooseSafeBacktickFence(body: string): string {
  let maxRun = 2
  const matches = body.match(/`+/g)
  if (matches) {
    for (const m of matches) {
      if (m.length > maxRun) maxRun = m.length
    }
  }
  return '`'.repeat(maxRun + 1)
}

function findBalancedSvgEnd(source: string, openSvgStart: number): number {
  const tagRe = /<(\/?)svg\b[^>]*>/gi
  tagRe.lastIndex = openSvgStart
  let depth = 0
  for (let m = tagRe.exec(source); m !== null; m = tagRe.exec(source)) {
    const isClose = m[1] === '/'
    const isSelfClosing = !isClose && /\/\s*>$/.test(m[0])
    if (isClose) {
      depth -= 1
      if (depth === 0) return tagRe.lastIndex
    } else if (!isSelfClosing) {
      depth += 1
    } else if (depth === 0) {
      return tagRe.lastIndex
    }
  }
  return -1
}

/**
 * V42-P1-8 (INV-V42-12): Pure-JS preprocessor that promotes standalone balanced `<svg>...</svg>`
 * blocks (outside fenced code blocks and inline backticks) into fenced ```svg blocks so they
 * render inside sandboxed `<InlineArtifactPreviewCard kind="svg" />` (0 `rehype-raw`, 0 `dangerouslySetInnerHTML`).
 */
export function promoteStandaloneSvgBlocks(markdown: string): string {
  if (!markdown || !/<svg[\s>]/i.test(markdown)) return markdown
  const out: string[] = []
  let i = 0
  let activeFenceChar = ''
  let activeFenceLen = 0
  let inlineTickLen = 0

  while (i < markdown.length) {
    const atLineStart = i === 0 || markdown[i - 1] === '\n'

    // Track fenced code blocks line-by-line (never mutate anything inside fences).
    if (atLineStart && inlineTickLen === 0) {
      let j = i
      while (j < markdown.length && (markdown[j] === ' ' || markdown[j] === '\t')) j += 1
      const ch = markdown[j]
      if (ch === '`' || ch === '~') {
        let k = j
        while (k < markdown.length && markdown[k] === ch) k += 1
        const runLen = k - j
        if (runLen >= 3) {
          const lineEnd = markdown.indexOf('\n', k)
          const endIdx = lineEnd === -1 ? markdown.length : lineEnd + 1
          const rest = markdown.slice(k, lineEnd === -1 ? markdown.length : lineEnd)
          if (activeFenceChar === '') {
            if (ch !== '`' || !rest.includes('`')) {
              activeFenceChar = ch
              activeFenceLen = runLen
            }
          } else if (activeFenceChar === ch && runLen >= activeFenceLen && /^\s*$/.test(rest)) {
            activeFenceChar = ''
            activeFenceLen = 0
          }
          out.push(markdown.slice(i, endIdx))
          i = endIdx
          continue
        }
      }
      if (activeFenceChar !== '') {
        const lineEnd = markdown.indexOf('\n', i)
        const endIdx = lineEnd === -1 ? markdown.length : lineEnd + 1
        out.push(markdown.slice(i, endIdx))
        i = endIdx
        continue
      }
    }

    // Track inline backtick spans so inline `<svg>` code snippets are never promoted.
    if (markdown[i] === '`') {
      let k = i
      while (k < markdown.length && markdown[k] === '`') k += 1
      const runLen = k - i
      if (inlineTickLen === 0) inlineTickLen = runLen
      else if (inlineTickLen === runLen) inlineTickLen = 0
      out.push(markdown.slice(i, k))
      i = k
      continue
    }

    if (inlineTickLen === 0 && markdown[i] === '<') {
      const slice = markdown.slice(i)
      const startMatch = /^(?:<\?xml[\s\S]*?\?>\s*)?(?:<!DOCTYPE\s+svg\b[^>]*>\s*)?<svg[\s>]/i.exec(slice)
      if (startMatch) {
        const svgTagOffset = startMatch[0].search(/<svg[\s>]/i)
        const endIdx = findBalancedSvgEnd(markdown, i + svgTagOffset)
        if (endIdx > i) {
          const svgBlock = markdown.slice(i, endIdx).trim()
          if (utf8Enc.encode(svgBlock).byteLength <= INLINE_ARTIFACT_MAX_BYTES) {
            const fence = chooseSafeBacktickFence(svgBlock)
            const prev = out.length > 0 ? out[out.length - 1] : ''
            const lead = prev.length === 0 || prev.endsWith('\n\n') ? '' : prev.endsWith('\n') ? '\n' : '\n\n'
            const trail = endIdx >= markdown.length ? '' : markdown[endIdx] === '\n' ? '\n' : '\n\n'
            out.push(`${lead}${fence}svg\n${svgBlock}\n${fence}${trail}`)
            i = endIdx
            continue
          }
        }
      }
    }

    out.push(markdown[i])
    i += 1
  }

  return out.join('')
}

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
  const normalized = promoteStandaloneSvgBlocks(markdown)
  FENCE_RE.lastIndex = 0
  for (let m = FENCE_RE.exec(normalized); m !== null; m = FENCE_RE.exec(normalized)) {
    const lang = (m[2] ?? '').trim().toLowerCase()
    const body = (m[3] ?? '').replace(/\n$/, '')
    const kind: InlineArtifactKind | null =
      lang === 'html' || lang === 'htm'
        ? 'html'
        : SVG_LANG_RE.test(lang) || ((!lang || lang === 'xml') && isSvgSourceContent(body))
          ? 'svg'
          : null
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
    const previewCtx =
      opts.sessionId && opts.workspaceScopeId
        ? { sessionId: opts.sessionId, scopeId: opts.workspaceScopeId }
        : undefined
    const text = opts.absPath && client.readLocalPreviewFile
      ? (
          previewCtx
            ? await client.readLocalPreviewFile(opts.absPath, previewCtx)
            : await client.readLocalPreviewFile(opts.absPath)
        ).content_utf8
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
