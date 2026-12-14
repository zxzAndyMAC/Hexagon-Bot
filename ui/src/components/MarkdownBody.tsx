// P1-2: Markdown renderer with Shiki syntax-highlighted fenced code blocks,
// localized language header, and 1-click Copy button aligned with Hexagon OKLCH tokens.
// Renders synchronous styled fallback immediately so initial frames and Vitest/happy-dom
// never blank out or fail on async WASM loading.
import {
  isValidElement,
  memo,
  useEffect,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
} from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { createHighlighter, type Highlighter } from 'shiki'
import { Icon } from '@/components/Icon'

const SUPPORTED_LANGS = [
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
]

const LANG_ALIASES: Record<string, string> = {
  typescript: 'ts',
  javascript: 'js',
  rs: 'rust',
  py: 'python',
  sh: 'bash',
  shell: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  md: 'markdown',
  plaintext: 'text',
  txt: 'text',
}

let highlighterPromise: Promise<Highlighter> | null = null
const highlightCache = new Map<string, string>()
const HIGHLIGHT_CACHE_CAP = 400

function getHighlighter(): Promise<Highlighter> {
  highlighterPromise ??= createHighlighter({
    themes: ['github-light', 'github-dark'],
    langs: SUPPORTED_LANGS,
  })
  return highlighterPromise
}

function normalizeLang(raw?: string): string | null {
  if (!raw) return null
  const lower = raw.trim().toLowerCase()
  if (!lower) return null
  return LANG_ALIASES[lower] ?? lower
}

function useDocumentTheme(): 'light' | 'dark' {
  const [theme, setTheme] = useState<'light' | 'dark'>(() =>
    typeof document !== 'undefined' && document.documentElement.dataset.theme === 'light'
      ? 'light'
      : 'dark',
  )
  useEffect(() => {
    if (typeof document === 'undefined' || typeof MutationObserver === 'undefined') return
    const sync = () =>
      setTheme(document.documentElement.dataset.theme === 'light' ? 'light' : 'dark')
    const observer = new MutationObserver(sync)
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['data-theme'],
    })
    return () => observer.disconnect()
  }, [])
  return theme
}

export function CodeBlock({ code, lang }: { code: string; lang?: string }) {
  const { t } = useTranslation()
  const theme = useDocumentTheme()
  const normalized = normalizeLang(lang)
  const cleanCode = code.replace(/\n$/, '')
  const cacheKey = `${theme}|${normalized ?? 'text'}|${cleanCode}`

  const [html, setHtml] = useState<string | null>(() => highlightCache.get(cacheKey) ?? null)
  const [copied, setCopied] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    const cached = highlightCache.get(cacheKey) ?? null
    setHtml(cached)
    if (cached) return
    // Skip heavy async WASM highlighter in Vitest unit tests so synchronous fallback stays deterministic.
    if (import.meta.env?.MODE === 'test') return

    let active = true
    void getHighlighter()
      .then((hl) => {
        if (!active) return
        const loaded = hl.getLoadedLanguages()
        const resolvedLang = normalized && loaded.includes(normalized) ? normalized : 'text'
        const out = hl.codeToHtml(cleanCode, {
          lang: resolvedLang,
          theme: theme === 'dark' ? 'github-dark' : 'github-light',
        })
        if (highlightCache.size >= HIGHLIGHT_CACHE_CAP) {
          for (const k of [...highlightCache.keys()].slice(0, HIGHLIGHT_CACHE_CAP / 2)) {
            highlightCache.delete(k)
          }
        }
        highlightCache.set(cacheKey, out)
        if (active) setHtml(out)
      })
      .catch(() => {
        // Keep synchronous plaintext fallback on highlighter errors.
      })
    return () => {
      active = false
    }
  }, [cacheKey, cleanCode, normalized, theme])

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
      {html ? (
        <div className="shiki-wrap" dangerouslySetInnerHTML={{ __html: html }} />
      ) : (
        <pre className="mono shiki-fallback">
          <code>{cleanCode}</code>
        </pre>
      )}
    </div>
  )
}

const markdownComponents: Components = {
  pre: ({ children }: { children?: ReactNode }) => {
    const child = (Array.isArray(children) ? children[0] : children) as
      | ReactElement<{ className?: string; children?: ReactNode }>
      | undefined
    if (isValidElement(child)) {
      const match = /language-([^\s]+)/.exec(child.props.className ?? '')
      const raw = child.props.children
      const text = Array.isArray(raw) ? raw.join('') : String(raw ?? '')
      return <CodeBlock code={text} lang={match?.[1]} />
    }
    return <pre>{children}</pre>
  },
  code: ({ children }: { children?: ReactNode }) => <code>{children}</code>,
}

export const MarkdownBody = memo(function MarkdownBody({ children }: { children: string }) {
  return (
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
      {children}
    </ReactMarkdown>
  )
})
