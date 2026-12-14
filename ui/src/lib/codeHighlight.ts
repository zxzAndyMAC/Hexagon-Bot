// W2-QA-FIX-UI (A3c · P0 Visual): Zero-WASM synchronous Shiki tokenizer using
// `shiki/core` + `shiki/engine/javascript` + static language grammars.
// Maps TextMate scopes to static Hexagon OKLCH CSS classes (`.hx-tk-*`) with zero WASM,
// zero Workers, zero inline `style="color:..."`, and zero `dangerouslySetInnerHTML`.
import { createHighlighterCoreSync, type HighlighterCore, type ThemedToken } from 'shiki/core'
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

const LANG_ALIASES: Record<string, string> = {
  typescript: 'ts',
  javascript: 'js',
  rs: 'rust',
  py: 'python',
  sh: 'bash',
  shell: 'bash',
  shellscript: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  md: 'markdown',
  plaintext: 'text',
  txt: 'text',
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
      scope.startsWith('markup.heading') ||
      scope.startsWith('markup.bold')
    ) {
      return 'hx-tk-k'
    }
    if (
      scope.startsWith('constant.') ||
      scope === 'constant' ||
      scope.startsWith('variable.language') ||
      scope.startsWith('entity.name.lifetime') ||
      scope.startsWith('markup.inline.raw')
    ) {
      return 'hx-tk-n'
    }
    if (
      scope.startsWith('entity.name.') ||
      scope.startsWith('support.function') ||
      scope.startsWith('support.type') ||
      scope.startsWith('variable.other.member') ||
      scope.startsWith('variable.other.property') ||
      scope.startsWith('variable.other.key') ||
      scope.startsWith('entity.other.attribute-name')
    ) {
      return 'hx-tk-f'
    }
  }

  return null
}

/**
 * Synchronously tokenizes source code using the pure-JS Shiki regex engine (zero WASM).
 * Returns `null` only for plaintext (`'text'`) or unrecognized languages.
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
