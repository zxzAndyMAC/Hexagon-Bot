// P0-10 + D58-UI-IDE-EDITOR Lightweight Built-in IDE Code Surface (0 .wasm, 0 dangerouslySetInnerHTML).
// - Files <= 256 KiB: synced line-number gutter + pure-JS Shiki syntax-highlighted overlay + metric-locked transparent textarea.
// - Unloaded languages (e.g. .swift, .go, .kt, Dockerfile, Makefile): lazy-load pure-JS Shiki grammar on demand without blocking typing.
// - Files > 256 KiB (up to 2 MiB): smoothly downgrades to lightweight plain-text monospace editor with calm large-file badge.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ensureCodeLanguageLoaded,
  inferIdeLanguage,
  isCodeLanguageLoaded,
  tokenizeCode,
  type HighlightedSpan,
} from '@/lib/codeHighlight'
import { IDE_HIGHLIGHT_THRESHOLD_BYTES } from '@/transport/client'
import { Badge } from '@/components/ui/badge'

const utf8Encoder = new TextEncoder()

export interface IdeCodeSurfaceProps {
  relPath: string
  value: string
  byteLength?: number
  readOnly: boolean
  highlightedLine: number | null
  jumpTarget: { path: string; line: number; nonce: number } | null
  onChange: (next: string) => void
  onSelectSnippet: (snippet: { startLine: number; endLine: number; text: string } | null) => void
  onSaveShortcut: () => void
}

export function IdeCodeSurface({
  relPath,
  value,
  byteLength,
  readOnly,
  highlightedLine,
  jumpTarget,
  onChange,
  onSelectSnippet,
  onSaveShortcut,
}: IdeCodeSurfaceProps) {
  const { t } = useTranslation()
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const overlayRef = useRef<HTMLPreElement | null>(null)
  const gutterRef = useRef<HTMLDivElement | null>(null)
  const lastConsumedJumpNonceRef = useRef<number | null>(null)
  const [grammarTick, setGrammarTick] = useState(0)

  const effectiveBytes = useMemo(() => {
    if (byteLength !== undefined) return byteLength
    if (value.length > IDE_HIGHLIGHT_THRESHOLD_BYTES) return value.length
    return utf8Encoder.encode(value).byteLength
  }, [byteLength, value])
  const isLargePlainMode = effectiveBytes > IDE_HIGHLIGHT_THRESHOLD_BYTES
  const lang = useMemo(() => inferIdeLanguage(relPath), [relPath])

  // On-demand pure-JS Shiki grammar loader for non-core languages (0 .wasm, StrictMode-safe).
  useEffect(() => {
    if (isLargePlainMode || lang === 'text' || isCodeLanguageLoaded(lang)) return
    let cancelled = false
    void ensureCodeLanguageLoaded(lang).then((loaded) => {
      if (!cancelled && loaded) {
        setGrammarTick((n) => n + 1)
      }
    })
    return () => {
      cancelled = true
    }
  }, [isLargePlainMode, lang])

  const lines = useMemo(() => value.split('\n'), [value])
  const tokenLines = useMemo<HighlightedSpan[][] | null>(() => {
    if (isLargePlainMode || lang === 'text') return null
    void grammarTick
    return tokenizeCode(value, lang)
  }, [isLargePlainMode, lang, grammarTick, value])

  const useHighlightOverlay = !isLargePlainMode && tokenLines !== null

  // Keep overlay & gutter scroll aligned immediately when dynamic grammar finishes loading.
  useEffect(() => {
    if (!useHighlightOverlay) return
    const ta = textareaRef.current
    const ov = overlayRef.current
    if (!ta || !ov) return
    ov.scrollTop = ta.scrollTop
    ov.scrollLeft = ta.scrollLeft
    if (gutterRef.current) gutterRef.current.scrollTop = ta.scrollTop
  }, [useHighlightOverlay, relPath])

  useEffect(() => {
    if (!jumpTarget || jumpTarget.path !== relPath || !textareaRef.current) return
    if (lastConsumedJumpNonceRef.current === jumpTarget.nonce) return
    lastConsumedJumpNonceRef.current = jumpTarget.nonce
    const lineIdx = Math.max(0, Math.min(lines.length - 1, jumpTarget.line - 1))
    let offset = 0
    for (let i = 0; i < lineIdx; i += 1) offset += lines[i].length + 1
    const ta = textareaRef.current
    ta.focus()
    ta.setSelectionRange(offset, offset + (lines[lineIdx]?.length ?? 0))
    const lineHeightPx = 20
    ta.scrollTop = Math.max(0, lineIdx * lineHeightPx - 80)
    if (overlayRef.current) {
      overlayRef.current.scrollTop = ta.scrollTop
      overlayRef.current.scrollLeft = ta.scrollLeft
    }
    if (gutterRef.current) gutterRef.current.scrollTop = ta.scrollTop
  }, [jumpTarget, relPath, lines])

  const syncScroll = () => {
    const ta = textareaRef.current
    if (!ta) return
    if (overlayRef.current) {
      overlayRef.current.scrollTop = ta.scrollTop
      overlayRef.current.scrollLeft = ta.scrollLeft
    }
    if (gutterRef.current) {
      gutterRef.current.scrollTop = ta.scrollTop
    }
  }

  const handleSelectChange = () => {
    const ta = textareaRef.current
    if (!ta) return
    const start = ta.selectionStart
    const end = ta.selectionEnd
    if (end <= start) {
      onSelectSnippet(null)
      return
    }
    const text = ta.value.slice(start, end)
    const startLine = ta.value.slice(0, start).split('\n').length
    const endLine = ta.value.slice(0, end).split('\n').length
    onSelectSnippet({ startLine, endLine, text })
  }

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
      e.preventDefault()
      onSaveShortcut()
      return
    }
    if (e.key === 'Tab' && !readOnly) {
      e.preventDefault()
      const ta = e.currentTarget
      const start = ta.selectionStart
      const end = ta.selectionEnd
      const next = `${ta.value.slice(0, start)}  ${ta.value.slice(end)}`
      onChange(next)
      requestAnimationFrame(() => {
        ta.setSelectionRange(start + 2, start + 2)
      })
    }
  }

  return (
    <div
      data-slot="ide-code-surface"
      data-ide-surface-mode={isLargePlainMode ? 'large-plain' : 'highlighted'}
      data-ide-lang={lang}
      className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-surface"
    >
      {isLargePlainMode && (
        <div
          data-ide-large-file-bar
          className="flex shrink-0 items-center justify-between border-b border-line-soft bg-inset px-3 py-1 text-[11px] text-ink-3"
        >
          <Badge variant="neutral" data-ide-large-file-badge>
            {t('ide.largeFilePlainMode')}
          </Badge>
          <span className="font-mono tabular-nums">
            {t('ide.largeFileHint')}
          </span>
        </div>
      )}

      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        {/* Synced Line-Number Gutter */}
        {!isLargePlainMode && (
          <div
            ref={gutterRef}
            aria-hidden="true"
            data-slot="ide-line-gutter"
            className="w-11 shrink-0 select-none overflow-hidden border-r border-line-soft bg-inset pt-3 pb-9 pr-2 text-right font-mono text-[11px] leading-[20px] text-ink-3 tabular-nums"
          >
            {lines.map((_, idx) => {
              const lineNum = idx + 1
              const isHighlighted = highlightedLine === lineNum
              return (
                <div
                  key={lineNum}
                  data-ide-gutter-line={lineNum}
                  data-ide-line-highlighted={isHighlighted ? 'true' : undefined}
                  className={isHighlighted ? 'bg-hover-2 font-semibold text-ink' : ''}
                >
                  {lineNum}
                </div>
              )
            })}
          </div>
        )}

        {/* Metric-Locked Code Overlay + Aligned Textarea */}
        <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
          {useHighlightOverlay && (
            <pre
              ref={overlayRef}
              aria-hidden="true"
              data-slot="ide-shiki-overlay"
              className="hx-ide-surface-text pointer-events-none absolute inset-0 overflow-hidden text-ink"
            >
              {tokenLines.map((tokLine, lineIdx) => {
                const lineNum = lineIdx + 1
                const isHighlighted = highlightedLine === lineNum
                return (
                  <span
                    key={lineNum}
                    className={isHighlighted ? 'block bg-hover/70' : 'block'}
                  >
                    {tokLine.length === 0
                      ? '\u200b'
                      : tokLine.map((tok, tokIdx) =>
                          tok.className ? (
                            <span key={tokIdx} className={tok.className}>
                              {tok.text}
                            </span>
                          ) : (
                            <span key={tokIdx}>{tok.text}</span>
                          ),
                        )}
                  </span>
                )
              })}
              {value.endsWith('\n') ? <span className="block">{'\u200b'}</span> : null}
            </pre>
          )}

          <textarea
            ref={textareaRef}
            data-ide-editor-textarea
            data-ide-overlay-active={useHighlightOverlay ? 'true' : 'false'}
            value={value}
            readOnly={readOnly}
            spellCheck={false}
            wrap="off"
            onScroll={syncScroll}
            onChange={(e) => onChange(e.target.value)}
            onSelect={handleSelectChange}
            onKeyDown={handleKeyDown}
            className={[
              'hx-ide-surface-text hx-ide-textarea absolute inset-0 h-full w-full resize-none overflow-auto outline-none',
              useHighlightOverlay ? 'bg-transparent' : 'bg-surface',
            ].join(' ')}
          />
        </div>
      </div>
    </div>
  )
}
