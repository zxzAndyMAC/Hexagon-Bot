// W2-QA-FIX-UI (A3c · P0 Visual) + D58-UI-IDE-EDITOR: Zero-WASM pure-JS Shiki tokenizer using
// `shiki/core` + `shiki/engine/javascript` + 15 synchronously preloaded core grammars + on-demand
// pure-JS dynamic language loaders for all major file extensions & special filenames.
// Maps TextMate scopes to static Hexagon OKLCH CSS classes (`.hx-tk-*`) with zero WASM,
// zero Workers, zero inline `style="color:..."`, and zero `dangerouslySetInnerHTML`.
import {
  createHighlighterCoreSync,
  type HighlighterCore,
  type LanguageRegistration,
  type ThemedToken,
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
import themeGithubLight from 'shiki/themes/github-light.mjs'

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

let highlighterInstance: HighlighterCore | null = null
const tokenCache = new Map<string, HighlightedSpan[][]>()
const loadingLangs = new Map<string, Promise<boolean>>()
const HIGHLIGHT_CACHE_CAP = 400

function getHighlighter(): HighlighterCore {
  if (!highlighterInstance) {
    highlighterInstance = createHighlighterCoreSync({
      themes: [themeGithubLight],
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

function classifyToken(token: ThemedToken): SyntaxTokenClass | null {
  const scopes: string[] = []
  if (token.explanation) {
    for (const exp of token.explanation) {
      for (const s of exp.scopes) {
        if (s.scopeName) scopes.push(s.scopeName)
      }
    }
  }

  for (let i = scopes.length - 1; i >= 0; i -= 1) {
    const scope = scopes[i]
    if (scope.startsWith('comment.') || scope === 'comment') {
      return 'hx-tk-c'
    }
    if (
      scope.startsWith('markup.deleted') ||
      scope.startsWith('entity.name.tag') ||
      scope.startsWith('entity.other.attribute-name') ||
      scope.startsWith('meta.attribute') ||
      scope.startsWith('storage.modifier.attribute') ||
      scope.startsWith('storage.type.annotation') ||
      scope.startsWith('punctuation.definition.annotation') ||
      scope.includes('.annotation') ||
      scope === 'punctuation.definition.tag.begin' ||
      scope === 'punctuation.definition.tag.end'
    ) {
      return 'hx-tk-t'
    }
    if (scope.startsWith('support.type.property-name')) {
      return 'hx-tk-f'
    }
    if (
      scope.startsWith('string.') ||
      scope === 'string' ||
      scope.startsWith('punctuation.definition.string') ||
      scope.startsWith('markup.inserted')
    ) {
      return 'hx-tk-s'
    }
    if (
      scope.startsWith('keyword.') ||
      scope === 'keyword' ||
      scope.startsWith('storage.') ||
      scope === 'storage' ||
      scope.startsWith('markup.bold')
    ) {
      return 'hx-tk-k'
    }
    if (
      scope.startsWith('constant.') ||
      scope === 'constant' ||
      scope.startsWith('variable.language') ||
      scope.startsWith('entity.name.lifetime') ||
      scope.startsWith('markup.inline.raw') ||
      scope.startsWith('markup.heading')
    ) {
      return 'hx-tk-n'
    }
    if (
      scope.startsWith('entity.name.') ||
      scope.startsWith('entity.other.inherited-class') ||
      scope.startsWith('support.function') ||
      scope.startsWith('support.type') ||
      scope.startsWith('support.class') ||
      scope.startsWith('variable.other.member') ||
      scope.startsWith('variable.other.property') ||
      scope.startsWith('variable.other.key')
    ) {
      return 'hx-tk-f'
    }
  }

  return null
}

/**
 * Synchronously tokenizes source code using the pure-JS Shiki regex engine (zero WASM).
 * Returns `null` only for plaintext (`'text'`) or languages not yet loaded.
 */
export function tokenizeCode(code: string, lang?: string): HighlightedSpan[][] | null {
  const normalized = normalizeCodeLang(lang)
  if (!normalized || normalized === 'text') return null
  const cleanCode = code.replace(/\n$/, '')
  const cacheKey = `${normalized}|${cleanCode}`
  const cached = tokenCache.get(cacheKey)
  if (cached) return cached

  try {
    const hl = getHighlighter()
    const loaded = hl.getLoadedLanguages()
    if (!loaded.includes(normalized)) return null
    const { tokens } = hl.codeToTokens(cleanCode, {
      lang: normalized,
      theme: 'github-light',
      includeExplanation: 'scopeName',
    })
    const lines: HighlightedSpan[][] = tokens.map((line) => {
      const merged: HighlightedSpan[] = []
      for (const tok of line) {
        if (!tok.content) continue
        const cls = classifyToken(tok)
        const prev = merged[merged.length - 1]
        if (prev && prev.className === cls) {
          prev.text += tok.content
        } else {
          merged.push({ text: tok.content, className: cls })
        }
      }
      return merged
    })
    if (tokenCache.size >= HIGHLIGHT_CACHE_CAP) {
      for (const k of [...tokenCache.keys()].slice(0, HIGHLIGHT_CACHE_CAP / 2)) {
        tokenCache.delete(k)
      }
    }
    tokenCache.set(cacheKey, lines)
    return lines
  } catch {
    return null
  }
}
