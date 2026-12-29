// W2-QA-FIX-UI (A3c · P0 Visual) + D58-UI-IDE-EDITOR: Zero-WASM pure-JS Shiki tokenizer using
// `shiki/core` + `shiki/engine/javascript` + 15 synchronously preloaded core grammars + on-demand
// pure-JS dynamic language loaders for all major file extensions & special filenames.
// Maps TextMate scopes to static Hexagon OKLCH CSS classes (`.hx-tk-*`) with zero WASM,
// zero Workers, zero inline `style="color:..."`, and zero `dangerouslySetInnerHTML`.
import {
  createHighlighterCoreSync,
  type HighlighterCore,
  type LanguageRegistration,
  type ThemeRegistrationRaw,
} from 'shiki/core'
import { createJavaScriptRegexEngine } from 'shiki/engine/javascript'
import langBash from 'shiki/langs/bash.mjs'
import langCss from 'shiki/langs/css.mjs'
import langDiff from 'shiki/langs/diff.mjs'
import langHtml from 'shiki/langs/html.mjs'
import langJavascript from 'shiki/langs/javascript.mjs'
import langJson from 'shiki/langs/json.mjs'
import langJsx from 'shiki/langs/jsx.mjs'
import langMarkdown from 'shiki/langs/markdown.mjs'
import langPython from 'shiki/langs/python.mjs'
import langRust from 'shiki/langs/rust.mjs'
import langSql from 'shiki/langs/sql.mjs'
import langToml from 'shiki/langs/toml.mjs'
import langTsx from 'shiki/langs/tsx.mjs'
import langTypescript from 'shiki/langs/typescript.mjs'
import langYaml from 'shiki/langs/yaml.mjs'

export const SUPPORTED_LANGS = [
  'ts',
  'tsx',
  'js',
  'jsx',
  'rust',
  'python',
  'bash',
  'json',
  'css',
  'html',
  'toml',
  'yaml',
  'markdown',
  'diff',
  'sql',
  'text',
] as const

export interface IdeLanguageInfo {
  id: string
  label: string
}

const LANG_ALIASES: Record<string, string> = {
  typescript: 'ts',
  mts: 'ts',
  cts: 'ts',
  javascript: 'js',
  mjs: 'js',
  cjs: 'js',
  rs: 'rust',
  py: 'python',
  pyi: 'python',
  sh: 'bash',
  shell: 'bash',
  shellscript: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  md: 'markdown',
  mdx: 'markdown',
  patch: 'diff',
  htm: 'html',
  svg: 'xml',
  plist: 'xml',
  objc: 'objective-c',
  m: 'objective-c',
  mm: 'objective-c',
  kt: 'kotlin',
  kts: 'kotlin',
  'c++': 'cpp',
  cc: 'cpp',
  cxx: 'cpp',
  hpp: 'cpp',
  h: 'c',
  'c#': 'csharp',
  cs: 'csharp',
  rb: 'ruby',
  gql: 'graphql',
  protobuf: 'proto',
  dockerfile: 'docker',
  make: 'makefile',
  env: 'dotenv',
  properties: 'ini',
  xcconfig: 'ini',
  plaintext: 'text',
  txt: 'text',
}

const EXT_TO_IDE_LANG: Record<string, IdeLanguageInfo> = {
  // Apple / Mobile
  swift: { id: 'swift', label: 'Swift' },
  m: { id: 'objective-c', label: 'Objective-C' },
  mm: { id: 'objective-c', label: 'Objective-C' },
  kt: { id: 'kotlin', label: 'Kotlin' },
  kts: { id: 'kotlin', label: 'Kotlin' },
  dart: { id: 'dart', label: 'Dart' },
  // Systems / Backend
  rs: { id: 'rust', label: 'Rust' },
  go: { id: 'go', label: 'Go' },
  java: { id: 'java', label: 'Java' },
  c: { id: 'c', label: 'C' },
  h: { id: 'c', label: 'C' },
  cpp: { id: 'cpp', label: 'C++' },
  cc: { id: 'cpp', label: 'C++' },
  cxx: { id: 'cpp', label: 'C++' },
  hpp: { id: 'cpp', label: 'C++' },
  cs: { id: 'csharp', label: 'C#' },
  rb: { id: 'ruby', label: 'Ruby' },
  php: { id: 'php', label: 'PHP' },
  py: { id: 'python', label: 'Python' },
  pyi: { id: 'python', label: 'Python' },
  lua: { id: 'lua', label: 'Lua' },
  zig: { id: 'zig', label: 'Zig' },
  // Frontend / Styles / Templates
  ts: { id: 'ts', label: 'TypeScript' },
  mts: { id: 'ts', label: 'TypeScript' },
  cts: { id: 'ts', label: 'TypeScript' },
  tsx: { id: 'tsx', label: 'TSX' },
  js: { id: 'js', label: 'JavaScript' },
  mjs: { id: 'js', label: 'JavaScript' },
  cjs: { id: 'js', label: 'JavaScript' },
  jsx: { id: 'jsx', label: 'JSX' },
  vue: { id: 'vue', label: 'Vue' },
  svelte: { id: 'svelte', label: 'Svelte' },
  css: { id: 'css', label: 'CSS' },
  scss: { id: 'scss', label: 'SCSS' },
  less: { id: 'less', label: 'Less' },
  html: { id: 'html', label: 'HTML' },
  htm: { id: 'html', label: 'HTML' },
  xml: { id: 'xml', label: 'XML' },
  svg: { id: 'xml', label: 'XML' },
  plist: { id: 'xml', label: 'XML' },
  xcconfig: { id: 'ini', label: 'INI' },
  // Data / Ops / Docs
  json: { id: 'json', label: 'JSON' },
  jsonc: { id: 'jsonc', label: 'JSONC' },
  yaml: { id: 'yaml', label: 'YAML' },
  yml: { id: 'yaml', label: 'YAML' },
  toml: { id: 'toml', label: 'TOML' },
  ini: { id: 'ini', label: 'INI' },
  env: { id: 'dotenv', label: 'Dotenv' },
  sh: { id: 'bash', label: 'Shell' },
  bash: { id: 'bash', label: 'Shell' },
  zsh: { id: 'bash', label: 'Shell' },
  sql: { id: 'sql', label: 'SQL' },
  graphql: { id: 'graphql', label: 'GraphQL' },
  gql: { id: 'graphql', label: 'GraphQL' },
  proto: { id: 'proto', label: 'Protobuf' },
  md: { id: 'markdown', label: 'Markdown' },
  mdx: { id: 'markdown', label: 'Markdown' },
  diff: { id: 'diff', label: 'Diff' },
  patch: { id: 'diff', label: 'Diff' },
}

const PLAIN_TEXT_LANG: IdeLanguageInfo = { id: 'text', label: 'Plain Text' }

type LangGrammarLoader = () => Promise<{ default: LanguageRegistration | LanguageRegistration[] }>

const DYNAMIC_LANG_LOADERS: Record<string, LangGrammarLoader> = {
  swift: () => import('shiki/langs/swift.mjs'),
  'objective-c': () => import('shiki/langs/objective-c.mjs'),
  kotlin: () => import('shiki/langs/kotlin.mjs'),
  dart: () => import('shiki/langs/dart.mjs'),
  go: () => import('shiki/langs/go.mjs'),
  java: () => import('shiki/langs/java.mjs'),
  c: () => import('shiki/langs/c.mjs'),
  cpp: () => import('shiki/langs/cpp.mjs'),
  csharp: () => import('shiki/langs/csharp.mjs'),
  ruby: () => import('shiki/langs/ruby.mjs'),
  php: () => import('shiki/langs/php.mjs'),
  lua: () => import('shiki/langs/lua.mjs'),
  zig: () => import('shiki/langs/zig.mjs'),
  vue: () => import('shiki/langs/vue.mjs'),
  svelte: () => import('shiki/langs/svelte.mjs'),
  scss: () => import('shiki/langs/scss.mjs'),
  less: () => import('shiki/langs/less.mjs'),
  xml: () => import('shiki/langs/xml.mjs'),
  ini: () => import('shiki/langs/ini.mjs'),
  jsonc: () => import('shiki/langs/jsonc.mjs'),
  dotenv: () => import('shiki/langs/dotenv.mjs'),
  graphql: () => import('shiki/langs/graphql.mjs'),
  proto: () => import('shiki/langs/proto.mjs'),
  docker: () => import('shiki/langs/docker.mjs'),
  makefile: () => import('shiki/langs/makefile.mjs'),
}

export type SyntaxTokenClass =
  | 'hx-tk-k'
  | 'hx-tk-s'
  | 'hx-tk-f'
  | 'hx-tk-n'
  | 'hx-tk-t'
  | 'hx-tk-c'

export interface HighlightedSpan {
  text: string
  className: SyntaxTokenClass | null
}

export const HIGHLIGHT_CACHE_CAP = 64 as const
export const HIGHLIGHT_MAX_CACHE_ENTRY_BYTES = 24 * 1024
export const HIGHLIGHT_CACHE_IDLE_MS = 60_000 as const

const COLOR_TO_CLASS: Record<string, SyntaxTokenClass> = {
  '#000001': 'hx-tk-c',
  '#000002': 'hx-tk-t',
  '#000003': 'hx-tk-f',
  '#000004': 'hx-tk-s',
  '#000005': 'hx-tk-k',
  '#000006': 'hx-tk-n',
}

const HEXAGON_SCOPE_RULES = [
  {
    scope: [
      'entity.name',
      'entity.other.inherited-class',
      'support.function',
      'support.type',
      'support.class',
      'variable.other.member',
      'variable.other.property',
      'variable.other.key',
    ],
    settings: { foreground: '#000003' },
  },
  {
    scope: [
      'constant',
      'variable.language',
      'entity.name.lifetime',
      'markup.inline.raw',
      'markup.heading',
    ],
    settings: { foreground: '#000006' },
  },
  {
    scope: ['keyword', 'storage', 'markup.bold'],
    settings: { foreground: '#000005' },
  },
  {
    scope: ['string', 'punctuation.definition.string', 'markup.inserted'],
    settings: { foreground: '#000004' },
  },
  {
    scope: ['support.type.property-name'],
    settings: { foreground: '#000003' },
  },
  {
    scope: [
      'markup.deleted',
      'entity.name.tag',
      'entity.other.attribute-name',
      'meta.attribute',
      'meta.annotation',
      'entity.name.type.annotation',
      'storage.modifier.attribute',
      'storage.type.annotation',
      'punctuation.definition.annotation',
      'punctuation.definition.tag.begin',
      'punctuation.definition.tag.end',
    ],
    settings: { foreground: '#000002' },
  },
  {
    scope: ['comment'],
    settings: { foreground: '#000001' },
  },
]

// Fast scope-to-class theme avoids `includeExplanation: 'scopeName'` overhead while preserving
// identical Hexagon `.hx-tk-*` OKLCH CSS token mapping (zero inline style colors).
const HEXAGON_SCOPE_THEME: ThemeRegistrationRaw = {
  name: 'hexagon-scope-map',
  type: 'light',
  fg: '#000000',
  bg: '#ffffff',
  settings: HEXAGON_SCOPE_RULES,
  tokenColors: HEXAGON_SCOPE_RULES,
}

let highlighterInstance: HighlighterCore | null = null
const tokenCache = new Map<string, HighlightedSpan[][]>()
const loadingLangs = new Map<string, Promise<boolean>>()
let highlightIdleTimer: ReturnType<typeof setTimeout> | null = null
const utf8Encoder = new TextEncoder()

function cancelHighlightIdleTimer(): void {
  if (highlightIdleTimer !== null) {
    clearTimeout(highlightIdleTimer)
    highlightIdleTimer = null
  }
}

function touchHighlightIdleTimer(): void {
  cancelHighlightIdleTimer()
  if (tokenCache.size === 0) return
  highlightIdleTimer = setTimeout(() => {
    highlightIdleTimer = null
    tokenCache.clear()
  }, HIGHLIGHT_CACHE_IDLE_MS)
  const maybeNodeTimer = highlightIdleTimer as unknown as { unref?: () => void }
  maybeNodeTimer.unref?.()
}

if (typeof document !== 'undefined') {
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') {
      clearHighlightCache()
    }
  })
}

function hashHighlightCacheKey(lang: string, code: string): string {
  let h1 = 0x811c9dc5
  let h2 = 0x01000193
  for (let i = 0; i < code.length; i += 1) {
    const c = code.charCodeAt(i)
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0
  }
  return `${lang}:${code.length}:${h1.toString(36)}:${h2.toString(36)}`
}

export function getHighlightCacheSize(): number {
  return tokenCache.size
}

export function clearHighlightCache(): void {
  cancelHighlightIdleTimer()
  tokenCache.clear()
}

export function clearHighlightCacheForTest(): void {
  clearHighlightCache()
}

function getHighlighter(): HighlighterCore {
  if (!highlighterInstance) {
    highlighterInstance = createHighlighterCoreSync({
      themes: [HEXAGON_SCOPE_THEME],
      langs: [
        langTypescript,
        langTsx,
        langJavascript,
        langJsx,
        langRust,
        langPython,
        langBash,
        langJson,
        langCss,
        langHtml,
        langToml,
        langYaml,
        langMarkdown,
        langDiff,
        langSql,
      ],
      engine: createJavaScriptRegexEngine({ forgiving: true }),
    })
  }
  return highlighterInstance
}

export function normalizeCodeLang(raw?: string): string | null {
  if (!raw) return null
  const lower = raw.trim().toLowerCase()
  if (!lower) return null
  return LANG_ALIASES[lower] ?? lower
}

export function isMarkdownPath(relPath: string): boolean {
  const base = (relPath.split('/').pop() ?? relPath).toLowerCase()
  return base.endsWith('.md') || base.endsWith('.mdx')
}

export function inferIdeLanguageInfo(relPath: string): IdeLanguageInfo {
  const base = relPath.split('/').pop() ?? relPath
  const lower = base.toLowerCase()

  // Special filenames (exact or prefix match before extension fallback)
  if (lower === 'package.swift') return { id: 'swift', label: 'Swift' }
  if (lower === 'dockerfile' || lower.startsWith('dockerfile.')) {
    return { id: 'docker', label: 'Dockerfile' }
  }
  if (lower === 'makefile' || lower === 'gnumakefile') {
    return { id: 'makefile', label: 'Makefile' }
  }
  if (lower === 'podfile' || lower === 'gemfile') {
    return { id: 'ruby', label: 'Ruby' }
  }
  if (lower === '.env' || lower.startsWith('.env.')) {
    return { id: 'dotenv', label: 'Dotenv' }
  }
  if (lower === '.gitignore' || lower === '.editorconfig') {
    return { id: 'ini', label: 'INI' }
  }

  const dotIdx = lower.lastIndexOf('.')
  if (dotIdx === -1 || dotIdx === lower.length - 1) return PLAIN_TEXT_LANG
  const ext = lower.slice(dotIdx + 1)
  return EXT_TO_IDE_LANG[ext] ?? PLAIN_TEXT_LANG
}

export function inferIdeLanguage(relPath: string): string {
  return inferIdeLanguageInfo(relPath).id
}

export function isCodeLanguageLoaded(lang?: string): boolean {
  const normalized = normalizeCodeLang(lang)
  if (!normalized || normalized === 'text') return false
  return getHighlighter().getLoadedLanguages().includes(normalized)
}

/**
 * Pure-JS on-demand Shiki grammar loader with single-flight deduplication (zero WASM).
 * Resolves to `true` once the language is loaded in the shared HighlighterCore, or `false` on unsupported/failure.
 */
export async function ensureCodeLanguageLoaded(lang?: string): Promise<boolean> {
  const normalized = normalizeCodeLang(lang)
  if (!normalized || normalized === 'text') return false
  const hl = getHighlighter()
  if (hl.getLoadedLanguages().includes(normalized)) return true
  const loader = DYNAMIC_LANG_LOADERS[normalized]
  if (!loader) return false

  const inflight = loadingLangs.get(normalized)
  if (inflight) return inflight

  const promise = loader()
    .then((mod) => {
      hl.loadLanguageSync(mod.default)
      return hl.getLoadedLanguages().includes(normalized)
    })
    .catch(() => false)
    .finally(() => {
      loadingLangs.delete(normalized)
    })

  loadingLangs.set(normalized, promise)
  return promise
}

/**
 * Synchronously tokenizes source code using the pure-JS Shiki regex engine (zero WASM).
 * Uses hash-keyed LRU (cap 64, skips > 24 KiB blocks, clears on 60s idle / hidden / session switch)
 * and scope-mapped theme (zero `includeExplanation` overhead).
 * Returns `null` only for plaintext (`'text'`) or languages not yet loaded.
 */
export function tokenizeCode(
  code: string,
  lang?: string,
  opts?: { skipCache?: boolean },
): HighlightedSpan[][] | null {
  const normalized = normalizeCodeLang(lang)
  if (!normalized || normalized === 'text') return null
  const cleanCode = code.replace(/\n$/, '')
  if (
    cleanCode.length > HIGHLIGHT_MAX_CACHE_ENTRY_BYTES ||
    utf8Encoder.encode(cleanCode).byteLength > HIGHLIGHT_MAX_CACHE_ENTRY_BYTES
  ) {
    return null
  }
  const skipCache = Boolean(opts?.skipCache)
  const cacheKey = skipCache ? '' : hashHighlightCacheKey(normalized, cleanCode)
  if (!skipCache) {
    const cached = tokenCache.get(cacheKey)
    if (cached) {
      // True LRU promotion on hit.
      tokenCache.delete(cacheKey)
      tokenCache.set(cacheKey, cached)
      touchHighlightIdleTimer()
      return cached
    }
  }

  try {
    const hl = getHighlighter()
    const loaded = hl.getLoadedLanguages()
    if (!loaded.includes(normalized)) return null
    const { tokens } = hl.codeToTokens(cleanCode, {
      lang: normalized,
      theme: 'hexagon-scope-map',
    })
    const lines: HighlightedSpan[][] = tokens.map((line) => {
      const merged: HighlightedSpan[] = []
      for (const tok of line) {
        if (!tok.content) continue
        const cls = (tok.color ? COLOR_TO_CLASS[tok.color.toLowerCase()] : undefined) ?? null
        const prev = merged[merged.length - 1]
        if (prev && prev.className === cls) {
          prev.text += tok.content
        } else {
          merged.push({ text: tok.content, className: cls })
        }
      }
      return merged
    })
    if (!skipCache) {
      if (tokenCache.size >= HIGHLIGHT_CACHE_CAP) {
        const oldestKey = tokenCache.keys().next().value
        if (oldestKey !== undefined) tokenCache.delete(oldestKey)
      }
      tokenCache.set(cacheKey, lines)
      touchHighlightIdleTimer()
    }
    return lines
  } catch {
    return null
  }
}
