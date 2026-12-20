// W2-QA-FIX-UI (A3c · P0 Visual): Zero-WASM synchronous Shiki syntax-highlighted Markdown renderer
// using pure React spans mapped to static Hexagon OKLCH CSS classes (`.hx-tk-*`).
// Zero WASM, zero Workers, zero inline `style="color:..."`, zero `dangerouslySetInnerHTML`.
import {
  isValidElement,
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
} from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { FileCode2 } from 'lucide-react'
import { Icon } from '@/components/Icon'
import { normalizeCodeLang, tokenizeCode } from '@/lib/codeHighlight'
import { useAppStore } from '@/store'
import type { ArtifactKind } from '@/stores/artifactsSlice'

function detectPreviewableArtifactKind(rawLang?: string, code?: string): ArtifactKind | null {
  const lower = (rawLang ?? '').trim().toLowerCase()
  if (lower === 'html' || lower === 'htm') return 'html'
  if (lower === 'svg') return 'svg'
  if (lower === 'mermaid') return 'mermaid'
  if (lower === 'csv') return 'csv'
  if (lower === 'markdown' || lower === 'md') return 'markdown'
  if (!lower && code && /^\s*<svg[\s>]/i.test(code)) return 'svg'
  return null
}

export function CodeBlock({
  code,
  lang,
  allowArtifactPreview = true,
}: {
  code: string
  lang?: string
  allowArtifactPreview?: boolean
}) {
  const { t } = useTranslation()
  const normalized = normalizeCodeLang(lang)
  const cleanCode = code.replace(/\n$/, '')
  const artifactKind = allowArtifactPreview ? detectPreviewableArtifactKind(lang, cleanCode) : null

  const tokenizedLines = useMemo(
    () => tokenizeCode(cleanCode, normalized ?? undefined),
    [cleanCode, normalized],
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
          {artifactKind && (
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

const REMARK_PLUGINS_DEFAULT = [remarkGfm]
const REMARK_PLUGINS_SOFT_BREAKS = [remarkGfm, remarkSoftBreaks]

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
  a: ({ href, children }: { href?: string; children?: ReactNode }) => (
    <a href={href || undefined} target="_blank" rel="noopener noreferrer">
      {children}
    </a>
  ),
}

export const MarkdownBody = memo(function MarkdownBody({
  children,
  preserveLineBreaks = false,
  className,
}: {
  children: string
  preserveLineBreaks?: boolean
  className?: string
}) {
  const plugins = preserveLineBreaks ? REMARK_PLUGINS_SOFT_BREAKS : REMARK_PLUGINS_DEFAULT
  const content = (
    <ReactMarkdown remarkPlugins={plugins} components={markdownComponents}>
      {children}
    </ReactMarkdown>
  )
  return className ? <div className={className}>{content}</div> : content
})
