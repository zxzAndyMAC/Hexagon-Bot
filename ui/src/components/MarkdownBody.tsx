// W2-QA-FIX-UI (A3c · P0 Visual): Zero-WASM synchronous Shiki syntax-highlighted Markdown renderer
// using pure React spans mapped to static Hexagon OKLCH CSS classes (`.hx-tk-*`).
// Zero WASM, zero Workers, zero inline `style="color:..."`, zero `dangerouslySetInnerHTML`.
import {
  createContext,
  isValidElement,
  memo,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
  type ReactElement,
  type ReactNode,
} from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { FileCode2, ShieldAlert } from 'lucide-react'
import type { SessionId, WorkspaceScopeId } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { Icon } from '@/components/Icon'
import { normalizeCodeLang, tokenizeCode } from '@/lib/codeHighlight'
import { normalizeProtocolError, type LocalPreviewFileContext } from '@/transport/client'
import { useAppStore } from '@/store'
import type { ArtifactKind } from '@/stores/artifactsSlice'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import {
  INLINE_ARTIFACT_MAX_BYTES,
  inlineContentFingerprint,
  isSvgSourceContent,
  promoteStandaloneSvgBlocks,
} from '@/components/artifacts/inlineArtifactPool'

const inlineUtf8Encoder = new TextEncoder()

function detectPreviewableArtifactKind(rawLang?: string, code?: string): ArtifactKind | null {
  const lower = (rawLang ?? '').trim().toLowerCase()
  if (lower === 'html' || lower === 'htm') return 'html'
  if (lower === 'svg' || lower === 'svg+xml' || lower === 'image/svg+xml') return 'svg'
  if (lower === 'mermaid') return 'mermaid'
  if (lower === 'csv') return 'csv'
  if (lower === 'markdown' || lower === 'md') return 'markdown'
  if ((!lower || lower === 'xml') && code && isSvgSourceContent(code)) return 'svg'
  return null
}

export function CodeBlock({
  code,
  lang,
  allowArtifactPreview = true,
  streaming = false,
  streamingPreviewHint = false,
}: {
  code: string
  lang?: string
  allowArtifactPreview?: boolean
  streaming?: boolean
  streamingPreviewHint?: boolean
}) {
  const { t } = useTranslation()
  const normalized = normalizeCodeLang(lang)
  const cleanCode = code.replace(/\n$/, '')
  const artifactKind = allowArtifactPreview ? detectPreviewableArtifactKind(lang, cleanCode) : null

  const tokenizedLines = useMemo(
    () => (streaming ? null : tokenizeCode(cleanCode, normalized ?? undefined)),
    [cleanCode, normalized, streaming],
  )
  const [copied, setCopied] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

  const handleCopy = () => {
    void navigator.clipboard?.writeText(cleanCode).catch(() => {})
    setCopied(true)
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    copyTimerRef.current = setTimeout(() => setCopied(false), 1800)
  }

  const displayLang = lang?.trim() ? lang.trim() : t('chat.codePlainText')

  return (
    <div className="code-block" data-slot="code-block" data-code-lang={normalized ?? 'text'}>
      <div className="code-head">
        <span className="code-lang mono" data-code-lang-label>
          {displayLang}
        </span>
        <div className="inline-flex items-center gap-1">
          {streamingPreviewHint ? (
            <span data-inline-streaming-hint className="px-1.5 text-[11px] text-ink-3">
              {t('artifacts.inlineStreamingHint')}
            </span>
          ) : (
            artifactKind && (
              <button
                type="button"
                data-code-preview-artifact={artifactKind}
                onClick={() =>
                  useAppStore.getState().openArtifactPreview({
                    title: `${displayLang} ${t('artifacts.artifactWord')}`,
                    kind: artifactKind,
                    content: cleanCode,
                    sourceLanguage: normalized ?? lang,
                  })
                }
                aria-label={t('artifacts.openInPreview')}
                title={t('artifacts.openInPreview')}
                className="icon-btn code-copy hx-focus inline-flex items-center gap-1"
              >
                <FileCode2 className="size-3" />
                <span>{t('artifacts.modePreview')}</span>
              </button>
            )
          )}
          <button
            type="button"
            data-code-copy
            onClick={handleCopy}
            aria-label={copied ? t('common.copied') : t('common.copy')}
            className="icon-btn code-copy hx-focus inline-flex items-center"
          >
            <Icon name={copied ? 'check' : 'copy'} size={11} />
            <span>{copied ? t('common.copied') : t('common.copy')}</span>
          </button>
        </div>
      </div>
      {tokenizedLines ? (
        <div className="shiki-wrap">
          <pre className="hx-shiki mono">
            <code>
              {tokenizedLines.map((line, lineIdx) => (
                <span key={lineIdx} className="hx-shiki-line">
                  {line.map((span, spanIdx) =>
                    span.className ? (
                      <span key={spanIdx} className={span.className}>
                        {span.text}
                      </span>
                    ) : (
                      span.text
                    ),
                  )}
                  {lineIdx < tokenizedLines.length - 1 ? '\n' : null}
                </span>
              ))}
            </code>
          </pre>
        </div>
      ) : (
        <pre className="mono shiki-fallback">
          <code>{cleanCode}</code>
        </pre>
      )}
    </div>
  )
}

interface MdastNode {
  type: string
  value?: string
  children?: MdastNode[]
  data?: {
    hName?: string
    hProperties?: Record<string, unknown>
  }
}

const SKIP_SOFT_BREAK_NODES = new Set([
  'code',
  'inlineCode',
  'table',
  'tableRow',
  'tableCell',
  'heading',
  'definition',
  'html',
  'yaml',
  'toml',
])

const SOFT_BREAK_CONTAINERS = new Set(['paragraph', 'blockquote', 'listItem'])

function splitSoftBreaksInTree(node: MdastNode, insideAllowedContainer: boolean): void {
  if (SKIP_SOFT_BREAK_NODES.has(node.type)) return
  if (!Array.isArray(node.children)) return

  const allowHere = insideAllowedContainer || SOFT_BREAK_CONTAINERS.has(node.type)
  const nextChildren: MdastNode[] = []
  let mutated = false

  for (const child of node.children) {
    if (allowHere && child.type === 'text' && typeof child.value === 'string' && /[\r\n]/.test(child.value)) {
      const parts = child.value.split(/\r\n|\r|\n/)
      for (let i = 0; i < parts.length; i += 1) {
        if (parts[i].length > 0) {
          nextChildren.push({ type: 'text', value: parts[i] })
        }
        if (i < parts.length - 1) {
          nextChildren.push({ type: 'break' })
        }
      }
      mutated = true
    } else {
      splitSoftBreaksInTree(child, allowHere)
      nextChildren.push(child)
    }
  }

  if (mutated) {
    node.children = nextChildren
  }
}

/**
 * Zero-dependency mdast remark plugin that preserves single line breaks as `<br />` inside
 * `paragraph`, `blockquote`, and `listItem` text nodes without mutating `code`, `inlineCode`,
 * `table`, `heading`, or link destinations.
 */
function remarkSoftBreaks() {
  return (tree: MdastNode) => {
    splitSoftBreaksInTree(tree, false)
  }
}

const SAFE_BR_EXACT_RE = /^<br\s*\/?>$/i
const SAFE_BR_SPLIT_RE = /(<br\s*\/?>)/gi
const SKIP_BR_NODES = new Set(['code', 'inlineCode', 'yaml', 'toml', 'definition'])

function replaceSafeBrInTree(node: MdastNode): void {
  if (SKIP_BR_NODES.has(node.type) || !Array.isArray(node.children)) return
  const nextChildren: MdastNode[] = []
  let mutated = false

  for (const child of node.children) {
    if (child.type === 'html' && typeof child.value === 'string') {
      const trimmed = child.value.trim()
      if (SAFE_BR_EXACT_RE.test(trimmed)) {
        nextChildren.push({ type: 'break' })
        mutated = true
        continue
      }
      if (/<br\s*\/?>/i.test(child.value) && !/<(?!br\s*\/?>)/i.test(child.value)) {
        const parts = child.value.split(SAFE_BR_SPLIT_RE)
        for (const part of parts) {
          if (!part) continue
          if (SAFE_BR_EXACT_RE.test(part)) nextChildren.push({ type: 'break' })
          else nextChildren.push({ type: 'text', value: part })
        }
        mutated = true
        continue
      }
      nextChildren.push(child)
    } else if (child.type === 'text' && typeof child.value === 'string' && /<br\s*\/?>/i.test(child.value)) {
      const parts = child.value.split(SAFE_BR_SPLIT_RE)
      for (const part of parts) {
        if (!part) continue
        if (SAFE_BR_EXACT_RE.test(part)) nextChildren.push({ type: 'break' })
        else nextChildren.push({ type: 'text', value: part })
      }
      mutated = true
    } else {
      replaceSafeBrInTree(child)
      nextChildren.push(child)
    }
  }

  if (mutated) {
    node.children = nextChildren
  }
}

/**
 * Zero-`rehype-raw` mdast plugin that converts ONLY exact `<br>`, `<br/>`, `<br />` tags outside
 * code blocks/inlineCode into mdast `break` nodes (`<br />`), keeping all other HTML (including
 * `<script>` / `<img onerror>`) safely escaped as plain text (INV-V43-14).
 */
function remarkSafeBrTags() {
  return (tree: MdastNode) => {
    replaceSafeBrInTree(tree)
  }
}

const MAX_DETAILS_DEPTH = 4
const DETAILS_OR_SUMMARY_HINT_RE = /<\/?(?:details|summary)\b/i
const DETAILS_TAG_SCAN_RE = /<(\/?)(details|summary)(?:\s+([^>]*?)|(\s*))>/gi
const DETAILS_BOOLEAN_OPEN_ATTR_RE = /(?:^|\s)open(?:\s*=\s*(?:""|''|"open"|'open'|open))?(?=\s|$)/i
const FENCE_OPEN_RE = /^[ ]{0,3}(`{3,}|~{3,})/
const SAFE_INLINE_OPEN_TAG_RE = /^<(strong|b|em|i|code)>$/i
const SAFE_INLINE_CLOSE_TAG_RE = /^<\/(strong|b|em|i|code)>$/i
const SKIP_DETAILS_DESCENT_NODES = new Set(['code', 'inlineCode', 'yaml', 'toml', 'definition'])

function normalizeDetailsTagsOutsideInlineCode(line: string): string {
  if (!DETAILS_OR_SUMMARY_HINT_RE.test(line)) return line
  let out = ''
  let i = 0
  let segStart = 0
  const flushSegment = (end: number) => {
    if (end <= segStart) return
    const seg = line.slice(segStart, end)
    out += seg.replace(
      DETAILS_TAG_SCAN_RE,
      (_match, closing: string, rawTag: string, attrs?: string) => {
        const tag = rawTag.toLowerCase()
        if (closing === '/') {
          return `\n\n</${tag}>\n\n`
        }
        if (tag === 'details') {
          const hasOpen = Boolean(attrs && DETAILS_BOOLEAN_OPEN_ATTR_RE.test(attrs))
          return hasOpen ? '\n\n<details open>\n\n' : '\n\n<details>\n\n'
        }
        return '\n\n<summary>\n\n'
      },
    )
  }

  while (i < line.length) {
    if (line[i] === '`') {
      let tickCount = 1
      while (i + tickCount < line.length && line[i + tickCount] === '`') tickCount += 1
      const delim = '`'.repeat(tickCount)
      const closePos = line.indexOf(delim, i + tickCount)
      if (closePos >= 0) {
        flushSegment(i)
        out += line.slice(i, closePos + tickCount)
        i = closePos + tickCount
        segStart = i
        continue
      }
      i += tickCount
      continue
    }
    i += 1
  }
  flushSegment(line.length)
  return out
}

/**
 * Zero-`rehype-raw` preprocessor (INV-V47-TAIL-11):
 * - Skips fenced code blocks (`` ``` `` / `~~~`) and inline backtick code spans untouched.
 * - Normalizes `<details ...>` / `</details>` / `<summary ...>` / `</summary>` into isolated blocks
 *   so CommonMark parses inner Markdown blocks (lists, blockquotes, paragraphs, nested details).
 * - Strips every HTML attribute except boolean `open` on `<details>`.
 */
function normalizeSafeDetailsBlocks(markdown: string): string {
  if (!DETAILS_OR_SUMMARY_HINT_RE.test(markdown)) return markdown
  const lines = markdown.split(/\r\n|\r|\n/)
  const out: string[] = []
  let activeFenceChar: '`' | '~' | null = null
  let activeFenceLen = 0

  for (const line of lines) {
    if (activeFenceChar !== null) {
      out.push(line)
      const trimmed = line.trimStart()
      const leadSpaces = line.length - trimmed.length
      if (leadSpaces <= 3 && trimmed.startsWith(activeFenceChar)) {
        let run = 0
        while (run < trimmed.length && trimmed[run] === activeFenceChar) run += 1
        if (run >= activeFenceLen && trimmed.slice(run).trim() === '') {
          activeFenceChar = null
          activeFenceLen = 0
        }
      }
      continue
    }

    const fenceMatch = FENCE_OPEN_RE.exec(line)
    if (fenceMatch) {
      const marker = fenceMatch[1]
      const fenceCh = marker[0] as '`' | '~'
      const afterFence = line.slice(fenceMatch[0].length)
      // Backtick info strings cannot contain backticks (CommonMark §4.5).
      if (fenceCh === '~' || !afterFence.includes('`')) {
        activeFenceChar = fenceCh
        activeFenceLen = marker.length
        out.push(line)
        continue
      }
    }

    out.push(normalizeDetailsTagsOutsideInlineCode(line))
  }

  return out.join('\n')
}

function parseDetailsOpenMarker(node: MdastNode): { open: boolean } | null {
  if (node.type !== 'html' || typeof node.value !== 'string') return null
  const trimmed = node.value.trim()
  if (trimmed === '<details>') return { open: false }
  if (trimmed === '<details open>') return { open: true }
  return null
}

function isDetailsCloseMarker(node: MdastNode): boolean {
  return node.type === 'html' && typeof node.value === 'string' && node.value.trim() === '</details>'
}

function isSummaryOpenMarker(node: MdastNode): boolean {
  return node.type === 'html' && typeof node.value === 'string' && node.value.trim() === '<summary>'
}

function isSummaryCloseMarker(node: MdastNode): boolean {
  return node.type === 'html' && typeof node.value === 'string' && node.value.trim() === '</summary>'
}

function extractNodePlainText(nodes: readonly MdastNode[]): string {
  let out = ''
  for (const n of nodes) {
    if (typeof n.value === 'string') out += n.value
    else if (Array.isArray(n.children)) out += extractNodePlainText(n.children)
  }
  return out
}

function canonicalInlineTagKind(tag: string): 'strong' | 'emphasis' | 'inlineCode' {
  const lower = tag.toLowerCase()
  if (lower === 'strong' || lower === 'b') return 'strong'
  if (lower === 'em' || lower === 'i') return 'emphasis'
  return 'inlineCode'
}

function sanitizeInlineHtmlChildren(children: readonly MdastNode[]): MdastNode[] {
  const out: MdastNode[] = []
  let i = 0
  while (i < children.length) {
    const child = children[i]
    if (child.type === 'html' && typeof child.value === 'string') {
      const trimmed = child.value.trim()
      const openMatch = SAFE_INLINE_OPEN_TAG_RE.exec(trimmed)
      if (openMatch) {
        const openTag = openMatch[1].toLowerCase()
        let nested = 1
        let closeIdx = -1
        for (let j = i + 1; j < children.length; j += 1) {
          const cand = children[j]
          if (cand.type !== 'html' || typeof cand.value !== 'string') continue
          const ct = cand.value.trim()
          const om = SAFE_INLINE_OPEN_TAG_RE.exec(ct)
          if (om && om[1].toLowerCase() === openTag) {
            nested += 1
          } else {
            const cm = SAFE_INLINE_CLOSE_TAG_RE.exec(ct)
            if (cm && cm[1].toLowerCase() === openTag) {
              nested -= 1
              if (nested === 0) {
                closeIdx = j
                break
              }
            }
          }
        }
        if (closeIdx > i) {
          const kind = canonicalInlineTagKind(openTag)
          const inner = sanitizeInlineHtmlChildren(children.slice(i + 1, closeIdx))
          if (kind === 'inlineCode') {
            out.push({ type: 'inlineCode', value: extractNodePlainText(inner) })
          } else {
            out.push({ type: kind, children: inner })
          }
          i = closeIdx + 1
          continue
        }
      }
      // Escape all unknown/unsafe HTML (e.g. `<script>`, `<img onerror>`, `<iframe>`, attributed tags) as plain text.
      out.push({ type: 'text', value: child.value })
      i += 1
      continue
    }
    if (!SKIP_DETAILS_DESCENT_NODES.has(child.type) && Array.isArray(child.children)) {
      out.push({ ...child, children: sanitizeInlineHtmlChildren(child.children) })
    } else {
      out.push(child)
    }
    i += 1
  }
  return out
}

function sanitizeDetailsSubtreeBlocks(nodes: readonly MdastNode[]): MdastNode[] {
  const out: MdastNode[] = []
  for (const node of nodes) {
    if (node.type === 'html' && typeof node.value === 'string') {
      out.push({ type: 'paragraph', children: [{ type: 'text', value: node.value }] })
      continue
    }
    if (node.type === 'safeDetails' || node.type === 'safeSummary') {
      out.push(node)
      continue
    }
    if (!SKIP_DETAILS_DESCENT_NODES.has(node.type) && Array.isArray(node.children)) {
      out.push({ ...node, children: sanitizeInlineHtmlChildren(node.children) })
    } else {
      out.push(node)
    }
  }
  return out
}

function extractSummaryPhrasing(summaryNodes: readonly MdastNode[]): MdastNode[] {
  const sanitized = sanitizeDetailsSubtreeBlocks(summaryNodes)
  const phrasing: MdastNode[] = []
  for (let i = 0; i < sanitized.length; i += 1) {
    const n = sanitized[i]
    if (n.type === 'paragraph' && Array.isArray(n.children)) {
      if (phrasing.length > 0) phrasing.push({ type: 'text', value: ' ' })
      phrasing.push(...n.children)
    } else {
      phrasing.push(n)
    }
  }
  return phrasing
}

function transformDetailsChildren(nodes: readonly MdastNode[], depth: number): MdastNode[] {
  const out: MdastNode[] = []
  let i = 0
  while (i < nodes.length) {
    const node = nodes[i]
    const openInfo = parseDetailsOpenMarker(node)
    if (openInfo) {
      let nested = 1
      let closeIdx = -1
      for (let j = i + 1; j < nodes.length; j += 1) {
        if (parseDetailsOpenMarker(nodes[j])) nested += 1
        else if (isDetailsCloseMarker(nodes[j])) {
          nested -= 1
          if (nested === 0) {
            closeIdx = j
            break
          }
        }
      }
      if (closeIdx < 0) {
        out.push({ type: 'paragraph', children: [{ type: 'text', value: node.value ?? '' }] })
        i += 1
        continue
      }
      const innerRaw = nodes.slice(i + 1, closeIdx)
      if (depth >= MAX_DETAILS_DEPTH) {
        // Exceeds MAX_DETAILS_DEPTH = 4: keep tags escaped as plain text while still sanitizing unsafe HTML.
        out.push({ type: 'paragraph', children: [{ type: 'text', value: node.value ?? '' }] })
        out.push(...sanitizeDetailsSubtreeBlocks(innerRaw))
        out.push({ type: 'paragraph', children: [{ type: 'text', value: nodes[closeIdx].value ?? '' }] })
        i = closeIdx + 1
        continue
      }

      const nestedTransformed = transformDetailsChildren(innerRaw, depth + 1)
      let sumOpenIdx = -1
      let sumCloseIdx = -1
      for (let k = 0; k < nestedTransformed.length; k += 1) {
        if (isSummaryOpenMarker(nestedTransformed[k])) {
          sumOpenIdx = k
          for (let m = k + 1; m < nestedTransformed.length; m += 1) {
            if (isSummaryCloseMarker(nestedTransformed[m])) {
              sumCloseIdx = m
              break
            }
          }
          break
        }
      }

      const detailsChildren: MdastNode[] = []
      if (sumOpenIdx >= 0 && sumCloseIdx > sumOpenIdx) {
        const beforeSummary = nestedTransformed.slice(0, sumOpenIdx)
        const summaryInner = nestedTransformed.slice(sumOpenIdx + 1, sumCloseIdx)
        const afterSummary = nestedTransformed.slice(sumCloseIdx + 1)
        const summaryNode: MdastNode = {
          type: 'safeSummary',
          data: { hName: 'summary', hProperties: {} },
          children: extractSummaryPhrasing(summaryInner),
        }
        detailsChildren.push(summaryNode)
        detailsChildren.push(...sanitizeDetailsSubtreeBlocks(beforeSummary))
        detailsChildren.push(...sanitizeDetailsSubtreeBlocks(afterSummary))
      } else {
        detailsChildren.push(...sanitizeDetailsSubtreeBlocks(nestedTransformed))
      }

      out.push({
        type: 'safeDetails',
        data: {
          hName: 'details',
          hProperties: openInfo.open ? { open: true } : {},
        },
        children: detailsChildren,
      })
      i = closeIdx + 1
      continue
    }

    if (!SKIP_DETAILS_DESCENT_NODES.has(node.type) && Array.isArray(node.children)) {
      out.push({ ...node, children: transformDetailsChildren(node.children, depth) })
    } else {
      out.push(node)
    }
    i += 1
  }
  return out
}

/**
 * Zero-`rehype-raw` mdast plugin that safely transforms `<details>`/`<summary>` blocks up to
 * `MAX_DETAILS_DEPTH = 4` with safe inline formatting (`strong`/`em`/`code`) and standard Markdown
 * blocks while escaping all unsafe/unknown HTML as plain text (INV-V47-TAIL-11).
 */
function remarkSafeDetails() {
  return (tree: MdastNode) => {
    if (!Array.isArray(tree.children)) return
    tree.children = transformDetailsChildren(tree.children, 0)
  }
}

const REMARK_PLUGINS_DEFAULT = [remarkGfm, remarkSafeBrTags, remarkSafeDetails]
const REMARK_PLUGINS_SOFT_BREAKS = [remarkGfm, remarkSafeBrTags, remarkSafeDetails, remarkSoftBreaks]
const ALLOWED_URL_SCHEMES = new Set(['http', 'https', 'mailto', 'file'])
const LINE_FRAGMENT_RE = /^#?L(\d+)(?:-L?\d+)?$/i

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function markdownUrlTransform(rawUrl: string): string {
  if (!rawUrl || hasControlChars(rawUrl)) return ''
  const trimmed = rawUrl.trim()
  if (!trimmed || trimmed.startsWith('//')) return ''
  if (trimmed.startsWith('#')) return trimmed

  const colonIdx = trimmed.indexOf(':')
  let firstDelim = -1
  for (const ch of ['/', '?', '#']) {
    const idx = trimmed.indexOf(ch)
    if (idx !== -1 && (firstDelim === -1 || idx < firstDelim)) firstDelim = idx
  }

  if (colonIdx >= 0 && (firstDelim === -1 || colonIdx < firstDelim)) {
    const scheme = trimmed.slice(0, colonIdx).toLowerCase()
    if (!/^[a-z][a-z0-9+.-]*$/.test(scheme) || !ALLOWED_URL_SCHEMES.has(scheme)) {
      return ''
    }
    if (scheme === 'http' || scheme === 'https') {
      try {
        const parsed = new URL(trimmed)
        return parsed.protocol === `${scheme}:` ? trimmed : ''
      } catch {
        return ''
      }
    }
    if (scheme === 'file') {
      return /^file:\/\/(?:localhost)?\//i.test(trimmed) ? trimmed : ''
    }
    return trimmed
  }

  return trimmed
}

function splitUrlParts(href: string): { pathPart: string; line?: number } {
  const hashIdx = href.indexOf('#')
  const beforeHash = hashIdx >= 0 ? href.slice(0, hashIdx) : href
  const fragment = hashIdx >= 0 ? href.slice(hashIdx + 1) : ''
  const queryIdx = beforeHash.indexOf('?')
  const pathPart = queryIdx >= 0 ? beforeHash.slice(0, queryIdx) : beforeHash
  const lineMatch = fragment ? LINE_FRAGMENT_RE.exec(fragment) : null
  const parsedLine = lineMatch ? Number(lineMatch[1]) : undefined
  const line = parsedLine && Number.isInteger(parsedLine) && parsedLine >= 1 ? parsedLine : undefined
  return { pathPart, line }
}

function normalizeRootPath(root: string | null | undefined): string | null {
  if (!root) return null
  const trimmed = root.trim()
  if (!trimmed.startsWith('/') || trimmed.includes('\\') || hasControlChars(trimmed)) return null
  const segs = trimmed.split('/')
  if (segs.some((s) => s === '..')) return null
  const cleaned = segs.filter((s) => s.length > 0 && s !== '.')
  return cleaned.length === 0 ? '/' : `/${cleaned.join('/')}`
}

function normalizeAbsoluteFileHref(href: string): { absPath: string; line?: number } | null {
  const { pathPart, line } = splitUrlParts(href)
  let rawPath = pathPart
  if (/^file:/i.test(rawPath)) {
    if (/^file:\/\/localhost\//i.test(rawPath)) {
      rawPath = rawPath.slice('file://localhost'.length)
    } else if (/^file:\/\/\//i.test(rawPath)) {
      rawPath = rawPath.slice('file://'.length)
    } else {
      return null
    }
  }
  let decoded: string
  try {
    decoded = decodeURIComponent(rawPath)
  } catch {
    return null
  }
  if (!decoded.startsWith('/') || decoded.includes('\\') || hasControlChars(decoded)) return null
  const rawSegs = decoded.split('/')
  if (rawSegs.some((s) => s === '..')) return null
  const cleaned = rawSegs.filter((s) => s.length > 0 && s !== '.')
  if (cleaned.length === 0) return null
  return { absPath: `/${cleaned.join('/')}`, line }
}

function normalizeRelativeFileHref(href: string): { relPath: string; line?: number } | null {
  const { pathPart, line } = splitUrlParts(href)
  let decoded: string
  try {
    decoded = decodeURIComponent(pathPart)
  } catch {
    return null
  }
  if (!decoded || decoded.startsWith('/') || decoded.includes('\\') || hasControlChars(decoded)) return null
  const rawSegs = decoded.split('/')
  if (rawSegs.some((s) => s === '..')) return null
  const cleaned = rawSegs.filter((s) => s.length > 0 && s !== '.')
  if (cleaned.length === 0) return null
  return { relPath: cleaned.join('/'), line }
}

let localPreviewSeq = 0

function pushBlockedPreviewToast(cleanedPath: string, code = 'validation_failed'): void {
  useAppStore.getState().pushToast({
    tone: 'err',
    text: i18n.t('chat.localPreviewBlocked'),
    code,
    action: {
      label: i18n.t('chat.localPreviewCopyPath'),
      run: () => {
        const writeText = navigator.clipboard?.writeText
        if (!writeText) return
        return writeText
          .call(navigator.clipboard, cleanedPath)
          .then(() => {
            useAppStore.getState().pushToast({
              tone: 'ok',
              text: i18n.t('chat.localPreviewPathCopied'),
            })
          })
          .catch(() => {})
      },
    },
  })
}

const SENSITIVE_SYSTEM_PATH_RE =
  /(?:^|\/)(?:\.ssh|\.aws|\.gnupg|\.hexagon)(?:\/|$)|^\/(?:etc|private\/etc|System|Library\/Keychains|var\/db)(?:\/|$)/i

function isPathInsideRoot(absPath: string, normalizedRoot: string): boolean {
  if (absPath === normalizedRoot) return true
  return normalizedRoot === '/' ? absPath.startsWith('/') : absPath.startsWith(`${normalizedRoot}/`)
}

function extractRelativePathByWorkspaceDisplayName(
  absPath: string,
  displayName: string | null | undefined,
): string | null {
  const leaf = displayName?.trim() ?? ''
  if (!leaf || leaf.startsWith('/') || leaf.includes('/') || leaf.includes('\\') || leaf === '.' || leaf === '..') {
    return null
  }
  if (SENSITIVE_SYSTEM_PATH_RE.test(absPath)) return null
  const segments = absPath.split('/')
  let matchIdx = -1
  for (let i = segments.length - 2; i >= 1; i -= 1) {
    if (segments[i] === leaf) {
      matchIdx = i
      break
    }
  }
  if (matchIdx < 1) return null
  const relSegments = segments.slice(matchIdx + 1)
  if (relSegments.length === 0) return null
  for (const seg of relSegments) {
    if (!seg || seg === '.' || seg === '..') return null
  }
  return relSegments.join('/')
}

async function openLocalPreviewFileFromLink(
  absPath: string,
  ctx?: LocalPreviewFileContext,
): Promise<void> {
  const seq = ++localPreviewSeq
  const state = useAppStore.getState()
  const client = state.client
  if (!client.readLocalPreviewFile) {
    state.pushToast({
      tone: 'err',
      text: i18n.t('chat.localPreviewUnsupported'),
      code: 'unsupported',
    })
    return
  }
  try {
    const res =
      ctx?.sessionId && ctx?.scopeId
        ? await client.readLocalPreviewFile(absPath, {
            sessionId: ctx.sessionId,
            scopeId: ctx.scopeId,
          })
        : await client.readLocalPreviewFile(absPath)
    if (seq !== localPreviewSeq || useAppStore.getState().client !== client) return
    if (/\.(?:md|markdown)$/i.test(res.file_name)) {
      useAppStore.getState().openArtifactPreview({
        id: `local-preview:${res.display_path}`,
        title: res.file_name,
        kind: 'markdown',
        content: res.content_utf8,
      })
    } else {
      const normalizedDisplay = res.display_path.replace(/^\/+/, '')
      const virtualPath = `attached/local-preview/${normalizedDisplay || res.file_name}`
      useAppStore.getState().openVirtualPreviewFile(virtualPath, res.content_utf8)
    }
  } catch (err) {
    if (seq !== localPreviewSeq || useAppStore.getState().client !== client) return
    const pe = normalizeProtocolError(err)
    if (pe.code === 'not_found') {
      useAppStore.getState().pushToast({
        tone: 'err',
        text: i18n.t('chat.localPreviewNotFound'),
        code: 'not_found',
      })
    } else if (
      pe.code === 'validation_failed' ||
      pe.code === 'secret_redaction_blocked' ||
      pe.code === 'unauthorized'
    ) {
      pushBlockedPreviewToast(absPath, pe.code)
    } else {
      useAppStore.getState().pushToast({
        tone: 'err',
        text: i18n.t('chat.localPreviewFailed'),
        code: pe.code,
      })
    }
  }
}

interface MarkdownRenderContextValue {
  workspaceRootPath?: string | null
  workspaceDisplayName?: string | null
  linkedRootPaths?: readonly string[]
  onOpenFile?: (path: string, line?: number) => void
  onOpenLocalPreviewFile?: (href: string) => void | Promise<void>
  allowInlineArtifactCard: boolean
  streaming: boolean
  inlineArtifactPrefix: string
  inlineSessionId: SessionId | null
  inlineWorkspaceScopeId: WorkspaceScopeId | null
  inlineMergedFileByFingerprint?: Record<string, string>
}

const DEFAULT_MARKDOWN_RENDER_CONTEXT: MarkdownRenderContextValue = Object.freeze({
  workspaceRootPath: null,
  workspaceDisplayName: null,
  linkedRootPaths: undefined,
  onOpenFile: undefined,
  onOpenLocalPreviewFile: undefined,
  allowInlineArtifactCard: false,
  streaming: false,
  inlineArtifactPrefix: 'md',
  inlineSessionId: null,
  inlineWorkspaceScopeId: null,
  inlineMergedFileByFingerprint: undefined,
})

const MarkdownRenderContext = createContext<MarkdownRenderContextValue>(DEFAULT_MARKDOWN_RENDER_CONTEXT)

function MarkdownPre({
  node,
  children,
}: {
  node?: { position?: { start?: { offset?: number; line?: number; column?: number } } }
  children?: ReactNode
}) {
  const {
    allowInlineArtifactCard,
    streaming,
    inlineArtifactPrefix,
    inlineSessionId,
    inlineWorkspaceScopeId,
    inlineMergedFileByFingerprint,
  } = useContext(MarkdownRenderContext)
  const child = (Array.isArray(children) ? children[0] : children) as
    | ReactElement<{ className?: string; children?: ReactNode }>
    | undefined
  if (isValidElement(child)) {
    const match = /language-([^\s]+)/.exec(child.props.className ?? '')
    const raw = child.props.children
    const text = Array.isArray(raw) ? raw.join('') : String(raw ?? '')
    const lang = match?.[1]
    const cleanCode = text.replace(/\n$/, '')
    const kind = detectPreviewableArtifactKind(lang, cleanCode)
    const isInlineKind = kind === 'html' || kind === 'svg'
    if (
      allowInlineArtifactCard &&
      !streaming &&
      isInlineKind &&
      inlineUtf8Encoder.encode(cleanCode).byteLength <= INLINE_ARTIFACT_MAX_BYTES
    ) {
      const fp = inlineContentFingerprint(kind, cleanCode)
      const start = node?.position?.start
      const posKey =
        start?.offset !== undefined
          ? String(start.offset)
          : start?.line !== undefined
            ? `${start.line}:${start.column ?? 0}`
            : '0'
      return (
        <InlineArtifactPreviewCard
          id={`${inlineArtifactPrefix}:${posKey}:${fp}`}
          kind={kind}
          content={cleanCode}
          sourceLanguage={lang ?? kind}
          sessionId={inlineSessionId}
          workspaceScopeId={inlineWorkspaceScopeId}
          mergedFilePath={inlineMergedFileByFingerprint?.[fp] ?? null}
        />
      )
    }
    return (
      <CodeBlock
        code={text}
        lang={lang}
        streaming={streaming}
        streamingPreviewHint={Boolean(streaming && isInlineKind)}
      />
    )
  }
  return <pre>{children}</pre>
}

function MarkdownCode({ children }: { children?: ReactNode }) {
  return <code>{children}</code>
}

function MarkdownTable({ children }: { children?: ReactNode }) {
  return (
    <div className="hx-table-wrap" data-slot="markdown-table-wrap">
      <table>{children}</table>
    </div>
  )
}

function MarkdownAnchor({ href, children }: { href?: string; children?: ReactNode }) {
  const { t } = useTranslation()
  const {
    workspaceRootPath,
    workspaceDisplayName,
    linkedRootPaths,
    onOpenFile,
    onOpenLocalPreviewFile,
    inlineSessionId,
    inlineWorkspaceScopeId,
  } = useContext(MarkdownRenderContext)
  const safeHref = href ? markdownUrlTransform(href) : ''
  const isExternalHttps = /^https:\/\//i.test(safeHref)
  const isFileOrAbsHref = /^file:/i.test(safeHref) || safeHref.startsWith('/')
  const parsedAbs = isFileOrAbsHref ? normalizeAbsoluteFileHref(safeHref) : null
  const normalizedRoot = normalizeRootPath(workspaceRootPath)
  const inPrimaryRoot = Boolean(parsedAbs && normalizedRoot && isPathInsideRoot(parsedAbs.absPath, normalizedRoot))
  const inLinkedRoot = Boolean(
    parsedAbs &&
      !inPrimaryRoot &&
      linkedRootPaths?.some((root) => isPathInsideRoot(parsedAbs.absPath, root)),
  )
  const isWorkspaceBound = Boolean(normalizedRoot || inlineWorkspaceScopeId || workspaceDisplayName?.trim())
  const inferredRelFromDisplayName =
    !normalizedRoot && isWorkspaceBound && parsedAbs && !SENSITIVE_SYSTEM_PATH_RE.test(parsedAbs.absPath)
      ? extractRelativePathByWorkspaceDisplayName(parsedAbs.absPath, workspaceDisplayName)
      : null
  const inDisplayNameWorkspace = Boolean(inferredRelFromDisplayName)
  const isOutOfWorkspaceBlocked = Boolean(
    isFileOrAbsHref && parsedAbs && !inPrimaryRoot && !inLinkedRoot && !inDisplayNameWorkspace,
  )

  if (isOutOfWorkspaceBlocked && parsedAbs) {
    return (
      <button
        type="button"
        data-out-of-workspace-link={parsedAbs.absPath}
        title={parsedAbs.absPath}
        aria-label={`${t('chat.outsideWorkspacePathBadge')}: ${parsedAbs.absPath}`}
        onClick={(e) => {
          e.preventDefault()
          pushBlockedPreviewToast(parsedAbs.absPath, 'validation_failed')
        }}
        className="hx-focus inline-flex max-w-full cursor-pointer items-center gap-1 rounded-full bg-inset px-2 py-0.5 align-baseline text-[11.5px] font-medium text-ink-2 ring-1 ring-line transition-colors hover:bg-hover hover:text-ink"
      >
        <ShieldAlert className="size-3 shrink-0 text-orange-ink" aria-hidden="true" />
        <span className="truncate">{children}</span>
        <span className="shrink-0 rounded bg-surface px-1 py-px text-[10px] text-ink-3 ring-1 ring-line-soft">
          {t('chat.outsideWorkspacePathBadge')}
        </span>
      </button>
    )
  }

  const handleClick = (e: MouseEvent<HTMLAnchorElement>) => {
    e.preventDefault()
    if (!safeHref) return

    // Branch 1: Pure #anchor (safe decodeURIComponent + getElementById, zero querySelector injection)
    if (safeHref.startsWith('#')) {
      const rawId = safeHref.slice(1)
      if (!rawId) return
      let decodedId: string
      try {
        decodedId = decodeURIComponent(rawId)
      } catch {
        return
      }
      if (!decodedId || hasControlChars(decodedId)) return
      document.getElementById(decodedId)?.scrollIntoView?.({ behavior: 'smooth', block: 'start' })
      return
    }

    // Branch 2: External web link (https:// -> client.openExternalHttps with error handling)
    if (isExternalHttps) {
      const client = useAppStore.getState().client
      if (client.openExternalHttps) {
        void client.openExternalHttps(safeHref).catch((err) => {
          const pe = normalizeProtocolError(err)
          useAppStore.getState().pushToast({
            tone: 'err',
            text: i18n.t('chat.externalLinkOpenFailed'),
            code: pe.code,
          })
        })
      } else {
        useAppStore.getState().pushToast({
          tone: 'err',
          text: i18n.t('chat.externalLinkOpenFailed'),
          code: 'unsupported',
        })
      }
      return
    }

    if (/^(?:http:\/\/|mailto:)/i.test(safeHref)) {
      useAppStore.getState().pushToast({
        tone: 'info',
        text: i18n.t('chat.externalLinkOpenFailed'),
      })
      return
    }

    // Branch 3 & 4: file:// or absolute path vs scheme-less relative path
    if (isFileOrAbsHref) {
      if (!parsedAbs) {
        pushBlockedPreviewToast(safeHref, 'validation_failed')
        return
      }
      if (inPrimaryRoot && normalizedRoot) {
        const relPath =
          parsedAbs.absPath === normalizedRoot
            ? ''
            : normalizedRoot === '/'
              ? parsedAbs.absPath.slice(1)
              : parsedAbs.absPath.slice(normalizedRoot.length + 1)
        if (relPath) {
          if (onOpenFile) {
            onOpenFile(relPath, parsedAbs.line)
          } else {
            useAppStore.getState().pushToast({
              tone: 'info',
              text: i18n.t('chat.fileLinkWorkspaceRequired'),
            })
          }
        } else {
          pushBlockedPreviewToast(parsedAbs.absPath, 'validation_failed')
        }
        return
      }
      if (inDisplayNameWorkspace && inferredRelFromDisplayName) {
        if (onOpenFile) {
          onOpenFile(inferredRelFromDisplayName, parsedAbs.line)
        } else if (onOpenLocalPreviewFile) {
          void Promise.resolve(onOpenLocalPreviewFile(safeHref)).catch((err) => {
            const pe = normalizeProtocolError(err)
            useAppStore.getState().pushToast({
              tone: 'err',
              text: i18n.t('chat.localPreviewFailed'),
              code: pe.code,
            })
          })
        } else {
          const previewCtx: LocalPreviewFileContext | undefined =
            inlineSessionId && inlineWorkspaceScopeId
              ? { sessionId: inlineSessionId, scopeId: inlineWorkspaceScopeId }
              : undefined
          void openLocalPreviewFileFromLink(parsedAbs.absPath, previewCtx)
        }
        return
      }
      if (inLinkedRoot) {
        const previewCtx: LocalPreviewFileContext | undefined =
          inlineSessionId && inlineWorkspaceScopeId
            ? { sessionId: inlineSessionId, scopeId: inlineWorkspaceScopeId }
            : undefined
        if (onOpenLocalPreviewFile) {
          void Promise.resolve(onOpenLocalPreviewFile(safeHref)).catch((err) => {
            const pe = normalizeProtocolError(err)
            useAppStore.getState().pushToast({
              tone: 'err',
              text: i18n.t('chat.localPreviewFailed'),
              code: pe.code,
            })
          })
        } else {
          void openLocalPreviewFileFromLink(parsedAbs.absPath, previewCtx)
        }
        return
      }
      pushBlockedPreviewToast(parsedAbs.absPath, 'validation_failed')
      return
    }

    // Scheme-less workspace relative path
    const rel = normalizeRelativeFileHref(safeHref)
    if (!rel) {
      pushBlockedPreviewToast(safeHref, 'validation_failed')
      return
    }
    if (onOpenFile) {
      onOpenFile(rel.relPath, rel.line)
    } else {
      useAppStore.getState().pushToast({
        tone: 'info',
        text: i18n.t('chat.fileLinkWorkspaceRequired'),
      })
    }
  }

  return (
    <a
      href={safeHref || undefined}
      target={isExternalHttps ? '_blank' : undefined}
      rel={isExternalHttps ? 'noopener noreferrer' : undefined}
      onClick={handleClick}
    >
      {children}
    </a>
  )
}

function MarkdownDetails({
  children,
  open,
}: {
  children?: ReactNode
  open?: boolean
}) {
  return (
    <details
      open={Boolean(open)}
      data-slot="markdown-details"
      className="my-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-ink ring-1 ring-line-soft"
    >
      {children}
    </details>
  )
}

function MarkdownSummary({ children }: { children?: ReactNode }) {
  return (
    <summary
      data-slot="markdown-summary"
      className="hx-focus cursor-pointer select-none font-medium text-ink"
    >
      {children}
    </summary>
  )
}

/** Frozen module-level component table so React never unmounts/remounts inline previews across renders (INV-V43-13). */
const MARKDOWN_COMPONENTS: Readonly<Components> = Object.freeze({
  pre: MarkdownPre,
  code: MarkdownCode,
  table: MarkdownTable,
  a: MarkdownAnchor,
  details: MarkdownDetails,
  summary: MarkdownSummary,
})

export const MarkdownBody = memo(function MarkdownBody({
  children,
  preserveLineBreaks = false,
  className,
  workspaceRootPath,
  workspaceDisplayName,
  onOpenFile,
  onOpenLocalPreviewFile,
  allowInlineArtifactCard = false,
  streaming = false,
  inlineArtifactPrefix = 'md',
  inlineSessionId = null,
  inlineWorkspaceScopeId = null,
  inlineMergedFileByFingerprint,
}: {
  children: string
  preserveLineBreaks?: boolean
  className?: string
  workspaceRootPath?: string | null
  workspaceDisplayName?: string | null
  onOpenFile?: (path: string, line?: number) => void
  onOpenLocalPreviewFile?: (href: string) => void | Promise<void>
  allowInlineArtifactCard?: boolean
  streaming?: boolean
  inlineArtifactPrefix?: string
  inlineSessionId?: SessionId | null
  inlineWorkspaceScopeId?: WorkspaceScopeId | null
  inlineMergedFileByFingerprint?: Record<string, string>
}) {
  const plugins = preserveLineBreaks ? REMARK_PLUGINS_SOFT_BREAKS : REMARK_PLUGINS_DEFAULT
  const workspaceSets = useAppStore((s) => s.workspaceSets)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const resolvedWorkspaceDisplayName = useMemo(() => {
    if (workspaceDisplayName?.trim()) return workspaceDisplayName.trim()
    if (!inlineWorkspaceScopeId) return null
    const matched = boundWorkspaces.find((b) => b.scope_id === inlineWorkspaceScopeId)
    return matched?.display_name?.trim() || null
  }, [workspaceDisplayName, inlineWorkspaceScopeId, boundWorkspaces])
  const linkedRootPaths = useMemo(() => {
    if (!inlineWorkspaceScopeId && !workspaceRootPath) return undefined
    const matchedSets = workspaceSets.filter((set) => {
      if (inlineWorkspaceScopeId && set.primary_scope_id === inlineWorkspaceScopeId) return true
      if (workspaceRootPath) {
        const primaryWs = boundWorkspaces.find((b) => b.scope_id === set.primary_scope_id)
        const normWs = normalizeRootPath(primaryWs?.display_name)
        const normRoot = normalizeRootPath(workspaceRootPath)
        if (normWs && normRoot && normWs === normRoot) return true
      }
      return false
    })
    if (matchedSets.length === 0) return undefined
    const roots: string[] = []
    for (const set of matchedSets) {
      for (const lr of set.linked_roots ?? []) {
        const candidate =
          lr.display_name ??
          boundWorkspaces.find((b) => b.scope_id === lr.workspace_scope_id)?.display_name
        const norm = normalizeRootPath(candidate)
        if (norm && !roots.includes(norm)) roots.push(norm)
      }
    }
    return roots.length > 0 ? roots : undefined
  }, [workspaceSets, boundWorkspaces, inlineWorkspaceScopeId, workspaceRootPath])

  const renderCtx = useMemo<MarkdownRenderContextValue>(
    () => ({
      workspaceRootPath,
      workspaceDisplayName: resolvedWorkspaceDisplayName,
      linkedRootPaths,
      onOpenFile,
      onOpenLocalPreviewFile,
      allowInlineArtifactCard,
      streaming,
      inlineArtifactPrefix,
      inlineSessionId,
      inlineWorkspaceScopeId,
      inlineMergedFileByFingerprint,
    }),
    [
      workspaceRootPath,
      resolvedWorkspaceDisplayName,
      linkedRootPaths,
      onOpenFile,
      onOpenLocalPreviewFile,
      allowInlineArtifactCard,
      streaming,
      inlineArtifactPrefix,
      inlineSessionId,
      inlineWorkspaceScopeId,
      inlineMergedFileByFingerprint,
    ],
  )
  const processedChildren = useMemo(() => {
    const promoted = allowInlineArtifactCard && !streaming ? promoteStandaloneSvgBlocks(children) : children
    return normalizeSafeDetailsBlocks(promoted)
  }, [allowInlineArtifactCard, streaming, children])
  const content = (
    <MarkdownRenderContext.Provider value={renderCtx}>
      <ReactMarkdown
        remarkPlugins={plugins}
        urlTransform={markdownUrlTransform}
        components={MARKDOWN_COMPONENTS}
      >
        {processedChildren}
      </ReactMarkdown>
    </MarkdownRenderContext.Provider>
  )
  return className ? <div className={className}>{content}</div> : content
})
