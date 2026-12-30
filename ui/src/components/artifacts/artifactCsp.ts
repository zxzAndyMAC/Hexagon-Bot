// Wave 3.4B Strict Offline Artifact Sandbox CSP, Theme Token Sync, URL Validation & SVG Sanitizer.
// Security invariants:
// - Opaque origin iframe sandbox (`allow-scripts` only; zero same-origin/top-nav/popups/forms/modals).
// - Zero-network meta CSP (`default-src 'none'; connect-src 'none'`).
// - Per-revision random channelToken for triple-verified postMessage bridge.
// - DOMPurify SVG sanitization prior to Blob URL `<img src>` rendering.
import DOMPurify from 'dompurify'

export const ARTIFACT_IFRAME_SANDBOX = 'allow-scripts' as const

export const ARTIFACT_SANDBOX_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';"

export const ARTIFACT_HEIGHT_MIN = 120
export const ARTIFACT_HEIGHT_MAX = 4000
export const ARTIFACT_HEIGHT_THROTTLE_MS = 16
export const LINK_COOLDOWN_MS = 5000
export const MAX_EXTERNAL_HTTPS_URL_BYTES = 2048

export interface SandboxThemePayload {
  mode: 'light' | 'dark'
  tokens: Record<string, string>
}

const SYNCED_TOKEN_NAMES = [
  '--page',
  '--canvas',
  '--surface',
  '--inset',
  '--hover',
  '--hover-2',
  '--ink',
  '--ink-2',
  '--ink-3',
  '--line',
  '--line-strong',
  '--line-soft',
  '--accent',
  '--accent-ink',
  '--accent-tint',
  '--green',
  '--orange',
  '--red',
  '--font',
  '--mono',
  '--r-xs',
  '--r-sm',
  '--r-card',
] as const

export function generateChannelToken(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID()
  }
  return `ch-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`
}

export function clampIframeHeight(raw: unknown): number | null {
  if (typeof raw !== 'number' || !Number.isFinite(raw)) return null
  return Math.max(ARTIFACT_HEIGHT_MIN, Math.min(ARTIFACT_HEIGHT_MAX, Math.round(raw)))
}

function hasControlOrWhitespace(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x20 || (code >= 0x7f && code <= 0x9f)) {
      return true
    }
  }
  return /\s/.test(value)
}

export function validateExternalHttpsHref(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (
    trimmed.length === 0 ||
    new TextEncoder().encode(trimmed).length > MAX_EXTERNAL_HTTPS_URL_BYTES ||
    hasControlOrWhitespace(trimmed)
  ) {
    return null
  }
  let parsed: URL
  try {
    parsed = new URL(trimmed)
  } catch {
    return null
  }
  if (
    parsed.protocol !== 'https:' ||
    parsed.username !== '' ||
    parsed.password !== '' ||
    !parsed.hostname ||
    parsed.hostname.endsWith('.')
  ) {
    return null
  }
  return parsed.toString()
}

export function readHostThemeTokens(): SandboxThemePayload {
  if (typeof document === 'undefined') {
    return { mode: 'light', tokens: {} }
  }
  const root = document.documentElement
  const rawTheme = root.dataset.theme ?? 'light'
  const mode: 'light' | 'dark' = rawTheme === 'dark' || rawTheme === 'night' ? 'dark' : 'light'
  const styles = typeof getComputedStyle === 'function' ? getComputedStyle(root) : null
  const tokens: Record<string, string> = {}
  if (styles) {
    for (const name of SYNCED_TOKEN_NAMES) {
      const val = styles.getPropertyValue(name).trim()
      if (val) tokens[name] = val
    }
  }
  return { mode, tokens }
}

function serializeThemeVars(tokens: Record<string, string>): string {
  return Object.entries(tokens)
    .map(([k, v]) => `${k}:${v};`)
    .join('')
}

const TAG_ATTRS = '(?:"[^"]*"|\'[^\']*\'|[^>"\'])*'
const META_TAG_RE = new RegExp(`<meta(?:[\\s/]${TAG_ATTRS})?>`, 'gi')
const BASE_TAG_RE = new RegExp(`<base(?:[\\s/]${TAG_ATTRS})?>`, 'gi')
const HTML_ATTR_RE = /([a-zA-Z_:][-a-zA-Z0-9_:.]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`/]+)))?/g

const LEADING_PREFIX = `^(?:\\s|<!--[\\s\\S]*?-->)*(?:<!doctype(?:[\\s/]${TAG_ATTRS})?>(?:\\s|<!--[\\s\\S]*?-->)*)?`
const OPEN_HTML_TAG = `<html(?:[\\s/]${TAG_ATTRS})?>`
const OPEN_HEAD_TAG = `<head(?:[\\s/]${TAG_ATTRS})?>`
const DOC_HTML_HEAD_RE = new RegExp(`^(${LEADING_PREFIX.slice(1)}${OPEN_HTML_TAG}(?:\\s|<!--[\\s\\S]*?-->)*${OPEN_HEAD_TAG})`, 'i')
const DOC_HEAD_RE = new RegExp(`^(${LEADING_PREFIX.slice(1)}${OPEN_HEAD_TAG})`, 'i')
const DOC_HTML_RE = new RegExp(`^(${LEADING_PREFIX.slice(1)}${OPEN_HTML_TAG})`, 'i')

function isUnsafeMetaTag(metaTag: string): boolean {
  const inner = metaTag.slice(5, -1)
  HTML_ATTR_RE.lastIndex = 0
  let match: RegExpExecArray | null = HTML_ATTR_RE.exec(inner)
  while (match !== null) {
    if (match[1].toLowerCase() === 'http-equiv') {
      const value = (match[2] ?? match[3] ?? match[4] ?? '').trim().toLowerCase()
      if (value === 'content-security-policy' || value === 'refresh') {
        return true
      }
    }
    match = HTML_ATTR_RE.exec(inner)
  }
  return false
}

function stripUnsafeMetaAndBase(rawHtml: string): string {
  return rawHtml
    .replace(META_TAG_RE, (tag) => (isUnsafeMetaTag(tag) ? '' : tag))
    .replace(BASE_TAG_RE, '')
}

export function buildSandboxedHtmlDocument(
  rawHtml: string,
  channelToken: string,
  initialTheme: SandboxThemePayload,
): string {
  const cleaned = stripUnsafeMetaAndBase(rawHtml)
  const tokenJson = JSON.stringify(channelToken)
  const themeCss = serializeThemeVars(initialTheme.tokens)
  const injectedHead = `<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${ARTIFACT_SANDBOX_CSP}"><style id="hx-sandbox-theme">:root{${themeCss}}html{height:100%;margin:0;padding:0;box-sizing:border-box;}body{margin:0;padding:0;min-height:100%;background:var(--surface,#fff);color:var(--ink,#18181b);font-family:var(--font,system-ui,sans-serif);box-sizing:border-box;}</style><script>(function(){var T=${tokenJson};function post(msg){try{window.parent.postMessage(Object.assign({channel:T},msg),'*');}catch(_){}}window.addEventListener('message',function(ev){var d=ev.data;if(!d||d.channel!==T||d.type!=='theme_sync')return;if(d.mode==='dark'||d.mode==='light'){document.documentElement.setAttribute('data-theme',d.mode);}if(d.tokens&&typeof d.tokens==='object'){var ks=Object.keys(d.tokens);for(var i=0;i<ks.length;i++){var k=ks[i];if(k.indexOf('--')===0&&typeof d.tokens[k]==='string'){document.documentElement.style.setProperty(k,d.tokens[k]);}}}});document.addEventListener('click',function(ev){var a=ev.target&&ev.target.closest?ev.target.closest('a[href]'):null;if(!a)return;var href=a.getAttribute('href')||'';if(href.indexOf('#')===0)return;ev.preventDefault();post({type:'link_click',href:href});},true);window.hexagonExport=function(kind,filenameSuggested){post({type:'export_request',kind:kind,filenameSuggested:filenameSuggested});};var lastAct=-2000,actEvs=['pointerdown','keydown','wheel'];function onAct(){var now=Date.now();if(now-lastAct<2000)return;lastAct=now;post({type:'activity'});}for(var j=0;j<actEvs.length;j++){window.addEventListener(actEvs[j],onAct,{passive:true,capture:true});}function offAct(){for(var j=0;j<actEvs.length;j++){window.removeEventListener(actEvs[j],onAct,{capture:true});}window.removeEventListener('pagehide',offAct);window.removeEventListener('unload',offAct);}window.addEventListener('pagehide',offAct);window.addEventListener('unload',offAct);})();</script>`

  const headMatch = DOC_HTML_HEAD_RE.exec(cleaned) ?? DOC_HEAD_RE.exec(cleaned)
  if (headMatch) {
    const splitAt = headMatch[0].length
    return `${cleaned.slice(0, splitAt)}${injectedHead}${cleaned.slice(splitAt)}`
  }
  const htmlMatch = DOC_HTML_RE.exec(cleaned)
  if (htmlMatch) {
    const splitAt = htmlMatch[0].length
    return `${cleaned.slice(0, splitAt)}<head>${injectedHead}</head>${cleaned.slice(splitAt)}`
  }
  return `<!doctype html><html data-theme="${initialTheme.mode}"><head>${injectedHead}</head><body>${cleaned}</body></html>`
}

const FORBIDDEN_SVG_TAGS = new Set([
  'script',
  'foreignobject',
  'iframe',
  'object',
  'embed',
  'applet',
  'animate',
  'set',
  'animatetransform',
  'animatemotion',
  'style',
  'audio',
  'video',
  'link',
  'meta',
  'base',
  'form',
  'input',
  'textarea',
  'button',
  'select',
  'handler',
  'listener',
])

function pruneUnsafeSvgTree(root: Element): void {
  const stack: Element[] = [root]
  while (stack.length > 0) {
    const el = stack.pop()!
    const children = [...el.children]
    for (const child of children) {
      if (FORBIDDEN_SVG_TAGS.has(child.tagName.toLowerCase())) {
        child.remove()
      } else {
        stack.push(child)
      }
    }
    for (const attr of [...el.attributes]) {
      const name = attr.name.toLowerCase()
      const val = attr.value.trim()
      if (name.startsWith('on')) {
        el.removeAttribute(attr.name)
        continue
      }
      if (name === 'href' || name === 'xlink:href' || name === 'src') {
        if (!val.startsWith('#')) {
          el.removeAttribute(attr.name)
        }
        continue
      }
      if (/javascript\s*:/i.test(val) || /data\s*:\s*text\/html/i.test(val)) {
        el.removeAttribute(attr.name)
      }
    }
  }
}

function parseAndCleanSvgXml(markup: string): string {
  if (typeof DOMParser === 'undefined') return ''
  try {
    const doc = new DOMParser().parseFromString(markup, 'image/svg+xml')
    const root = doc.documentElement
    if (!root || root.tagName.toLowerCase() !== 'svg') return ''
    if (root.querySelector('parsererror')) return ''
    pruneUnsafeSvgTree(root)
    if (!root.getAttribute('xmlns')) {
      root.setAttribute('xmlns', 'http://www.w3.org/2000/svg')
    }
    return root.outerHTML
  } catch {
    return ''
  }
}

export function sanitizeSvgMarkup(rawSvg: string): string {
  const rawTrimmed = rawSvg.trim()
  if (!rawTrimmed || !/<svg\b/i.test(rawTrimmed)) return ''

  // Primary pass: DOMPurify SVG profile (wrapped in a neutral <div> container so happy-dom preserves root <svg>,
  // while still strictly fail-closed — NEVER falls back to unpurified rawTrimmed).
  const purified = DOMPurify.sanitize(`<div>${rawTrimmed}</div>`, {
    USE_PROFILES: { svg: true, svgFilters: true },
    ADD_TAGS: ['div'],
    FORBID_TAGS: [
      'script',
      'foreignObject',
      'iframe',
      'object',
      'embed',
      'animate',
      'set',
      'animateTransform',
      'animateMotion',
      'style',
    ],
    FORBID_ATTR: ['onload', 'onerror', 'onclick', 'onmouseover', 'onfocus', 'onblur'],
  })
  let purifiedStr = typeof purified === 'string' ? purified.trim() : ''
  if (/^<div>[\s\S]*<\/div>$/i.test(purifiedStr)) {
    purifiedStr = purifiedStr.slice(5, -6).trim()
  }
  if (!purifiedStr || !/<svg\b/i.test(purifiedStr)) return ''

  // Secondary defense-in-depth pass strictly over DOMPurify output only.
  return parseAndCleanSvgXml(purifiedStr)
}

export interface ParsedCsvData {
  headers: string[]
  rows: string[][]
}

export type CsvParseResult = { ok: true; data: ParsedCsvData } | { ok: false; reason: string }

/** Strict pure-TS RFC-4180 CSV parser returning error on unclosed quotes or malformed quoting. */
export function parseRfc4180Csv(input: string): CsvParseResult {
  const text = input.replace(/^\uFEFF/, '')
  if (!text.trim()) {
    return { ok: false, reason: 'Empty CSV input' }
  }
  const rows: string[][] = []
  let row: string[] = []
  let field = ''
  let inQuotes = false
  let justClosedQuote = false

  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]
    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"'
          i += 1
        } else {
          inQuotes = false
          justClosedQuote = true
        }
      } else {
        field += ch
      }
      continue
    }

    if (justClosedQuote) {
      if (ch === ',') {
        row.push(field)
        field = ''
        justClosedQuote = false
        continue
      }
      if (ch === '\r') {
        if (text[i + 1] === '\n') i += 1
        row.push(field)
        rows.push(row)
        row = []
        field = ''
        justClosedQuote = false
        continue
      }
      if (ch === '\n') {
        row.push(field)
        rows.push(row)
        row = []
        field = ''
        justClosedQuote = false
        continue
      }
      return { ok: false, reason: `Malformed character after closing quote at offset ${i}` }
    }

    if (ch === '"') {
      if (field.length > 0) {
        return { ok: false, reason: `Unexpected quote inside unquoted field at offset ${i}` }
      }
      inQuotes = true
      continue
    }
    if (ch === ',') {
      row.push(field)
      field = ''
      continue
    }
    if (ch === '\r') {
      if (text[i + 1] === '\n') i += 1
      row.push(field)
      rows.push(row)
      row = []
      field = ''
      continue
    }
    if (ch === '\n') {
      row.push(field)
      rows.push(row)
      row = []
      field = ''
      continue
    }
    field += ch
  }

  if (inQuotes) {
    return { ok: false, reason: 'Unclosed quoted field in CSV' }
  }
  if (field.length > 0 || row.length > 0) {
    row.push(field)
    rows.push(row)
  }

  const nonEmptyRows = rows.filter((r) => !(r.length === 1 && r[0] === ''))
  if (nonEmptyRows.length === 0) {
    return { ok: false, reason: 'No rows found in CSV' }
  }
  const headers = nonEmptyRows[0]
  if (headers.length === 0 || headers.every((h) => h.trim() === '')) {
    return { ok: false, reason: 'Empty CSV header row' }
  }
  const colCount = headers.length
  const bodyRows: string[][] = []
  for (let r = 1; r < nonEmptyRows.length; r += 1) {
    if (nonEmptyRows[r].length !== colCount) {
      return { ok: false, reason: `Row ${r + 1} has ${nonEmptyRows[r].length} columns (expected ${colCount})` }
    }
    bodyRows.push(nonEmptyRows[r])
  }
  return { ok: true, data: { headers, rows: bodyRows } }
}

export function csvToJsonString(data: ParsedCsvData): string {
  const objects = data.rows.map((row) => {
    const obj: Record<string, string> = {}
    data.headers.forEach((h, idx) => {
      obj[h || `col_${idx + 1}`] = row[idx] ?? ''
    })
    return obj
  })
  return JSON.stringify(objects, null, 2)
}
