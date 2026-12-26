// V38-UI-GIT-SEARCH Quick Open Modal (⌘P / Ctrl+P) — D37 neutral fuzzy file jump (0 native <select>).
// Renders ranked basename + muted relative directory with strictly bounds-checked UTF-16 TextHighlightRange spans.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Search } from 'lucide-react'
import type { SessionId, TextHighlightRange, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { renderHighlightedSnippet } from '@/lib/highlightSnippet'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Badge } from '@/components/ui/badge'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Kbd } from '@/components/ui/kbd'

function sliceHighlightRanges(
  ranges: readonly TextHighlightRange[] | undefined,
  offset: number,
  segmentLength: number,
): TextHighlightRange[] {
  if (!ranges || ranges.length === 0 || segmentLength <= 0) return []
  const segEnd = offset + segmentLength
  const out: TextHighlightRange[] = []
  for (const r of ranges) {
    const start = Math.max(offset, Math.min(segEnd, Math.trunc(r.start_utf16)))
    const end = Math.max(offset, Math.min(segEnd, Math.trunc(r.end_utf16)))
    if (start < end) {
      out.push({ start_utf16: start - offset, end_utf16: end - offset })
    }
  }
  return out
}

export interface QuickOpenModalProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  sessionId: SessionId | null
  scopeId: WorkspaceScopeId | null
  onFileOpened?: (relPath: string) => void
}

function QuickOpenContentUnmountSentinel({ onUnmount }: { onUnmount: () => void }) {
  const onUnmountRef = useRef(onUnmount)

  useLayoutEffect(() => {
    onUnmountRef.current = onUnmount
  })

  useEffect(() => {
    return () => {
      onUnmountRef.current()
    }
  }, [])

  return null
}

function QuickOpenModalBody({
  sessionId,
  scopeId,
  onClose,
  onDidSelectFile,
  onResetSelectFile,
}: {
  sessionId: SessionId | null
  scopeId: WorkspaceScopeId | null
  onClose: () => void
  onDidSelectFile: (relPath: string) => void
  onResetSelectFile: () => void
}) {
  const { t } = useTranslation()
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const quickOpenFiles = useAppStore((s) => s.quickOpenFiles)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const setIdeDiffMode = useAppStore((s) => s.setIdeDiffMode)

  const bucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const [query, setQuery] = useState('')
  const [activeIndex, setActiveIndex] = useState(0)
  const [syncedScopeId, setSyncedScopeId] = useState<WorkspaceScopeId | null>(scopeId)
  const inputRef = useRef<HTMLInputElement | null>(null)
  const selectingRef = useRef(false)

  // N3: Immediately clear query & selection when switching workspace scope.
  if (scopeId !== syncedScopeId) {
    setSyncedScopeId(scopeId)
    setQuery('')
    setActiveIndex(0)
  }

  useEffect(() => {
    inputRef.current?.focus()
  }, [])

  useEffect(() => {
    if (!scopeId) return
    void quickOpenFiles(scopeId, query, sessionId)
  }, [scopeId, query, sessionId, quickOpenFiles])

  const hits = useMemo(() => bucket.quickOpenHits, [bucket.quickOpenHits])
  const safeActiveIndex = hits.length === 0 ? 0 : Math.min(activeIndex, hits.length - 1)
  const activeOptionId = hits[safeActiveIndex] ? `quick-open-hit-${safeActiveIndex}` : undefined

  const handleSelectHit = async (relPath: string) => {
    if (!sessionId || !scopeId || selectingRef.current) return
    selectingRef.current = true
    onResetSelectFile()
    const prevDiffMode = useAppStore.getState().ideDiffMode
    try {
      // R2-B2 + INV-D83-05: Exit Diff mode, await file open, and defer focus handoff until
      // DialogContent releases FocusScope & #root[aria-hidden] (never synchronously while open).
      setIdeDiffMode(false)
      let opened = false
      try {
        opened = await openWorkspaceFile(sessionId, scopeId, relPath)
      } catch {
        opened = false
      }
      if (opened) {
        onDidSelectFile(relPath)
        onClose()
      } else {
        if (prevDiffMode) setIdeDiffMode(true)
        onResetSelectFile()
      }
    } finally {
      selectingRef.current = false
    }
  }

  return (
    <div className="flex max-h-[min(70vh,480px)] flex-col overflow-hidden">
      <div className="flex items-center gap-2 border-b border-line-soft px-3.5 py-2.5">
        <Input
          ref={inputRef}
          autoFocus
          data-quick-open-input
          value={query}
          aria-label={t('ide.quickOpenPlaceholder')}
          aria-activedescendant={activeOptionId}
          placeholder={t('ide.quickOpenPlaceholder')}
          leading={<Search className="size-3.5 text-ink-3" />}
          onChange={(e) => {
            setActiveIndex(0)
            setQuery(e.target.value)
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown') {
              e.preventDefault()
              if (hits.length > 0) setActiveIndex((i) => (Math.min(i, hits.length - 1) + 1) % hits.length)
            } else if (e.key === 'ArrowUp') {
              e.preventDefault()
              if (hits.length > 0) {
                setActiveIndex((i) => (Math.min(i, hits.length - 1) - 1 + hits.length) % hits.length)
              }
            } else if (e.key === 'Enter') {
              e.preventDefault()
              const hit = hits[safeActiveIndex]
              if (hit) void handleSelectHit(hit.rel_path)
            }
          }}
          className="h-8 flex-1 text-[13px]"
        />
        <Kbd>Esc</Kbd>
      </div>

      <div
        role="listbox"
        aria-label={t('ide.quickOpenResultsAria')}
        className="min-h-[160px] flex-1 overflow-y-auto p-1.5"
      >
        {!scopeId ? (
          <div className="py-8 text-center text-[12px] text-ink-3">{t('ide.unboundHint')}</div>
        ) : hits.length === 0 && !bucket.quickOpenLoading ? (
          <div data-quick-open-empty className="py-8 text-center text-[12px] text-ink-3">
            {t('ide.quickOpenNoMatches')}
          </div>
        ) : (
          <div className="flex flex-col gap-0.5">
            {hits.map((hit, idx) => {
              const slashIdx = hit.rel_path.lastIndexOf('/')
              const dirPart = slashIdx === -1 ? '' : hit.rel_path.slice(0, slashIdx)
              const baseOffset = slashIdx === -1 ? 0 : slashIdx + 1
              const basePart = hit.rel_path.slice(baseOffset)
              const baseRanges = sliceHighlightRanges(hit.highlight_ranges, baseOffset, basePart.length)
              const dirRanges = dirPart ? sliceHighlightRanges(hit.highlight_ranges, 0, dirPart.length) : []
              const isActive = idx === safeActiveIndex

              return (
                <button
                  key={hit.rel_path}
                  id={`quick-open-hit-${idx}`}
                  type="button"
                  role="option"
                  aria-selected={isActive}
                  data-quick-open-hit={hit.rel_path}
                  data-quick-open-index={idx}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => void handleSelectHit(hit.rel_path)}
                  className={[
                    'hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 py-1.5 text-left transition-colors',
                    isActive ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover',
                  ].join(' ')}
                >
                  <FileTypeIcon name={basePart} kind="file" size={14} />
                  <div className="flex min-w-0 flex-1 items-baseline gap-2">
                    <span data-quick-open-basename className="shrink-0 truncate text-[12.5px] font-medium text-ink">
                      {renderHighlightedSnippet(basePart, baseRanges)}
                    </span>
                    {dirPart && (
                      <span data-quick-open-dir className="min-w-0 truncate font-mono text-[11px] text-ink-3">
                        {renderHighlightedSnippet(dirPart, dirRanges)}
                      </span>
                    )}
                  </div>
                  {hit.in_active_turn && (
                    <Badge variant="neutral" className="h-[18px] shrink-0 px-1.5 text-[10px]">
                      {t('ide.quickOpenActiveTurn')}
                    </Badge>
                  )}
                </button>
              )
            })}
          </div>
        )}
      </div>

      {scopeId && (
        <div className="flex items-center justify-between border-t border-line-soft bg-inset px-3 py-1.5 font-mono text-[10.5px] text-ink-3 tabular-nums">
          <span>{t('ide.quickOpenIndexed', { count: bucket.quickOpenIndexedFiles })}</span>
          <span>↑↓ · ↵</span>
        </div>
      )}
    </div>
  )
}

export function QuickOpenModal({ open, onOpenChange, sessionId, scopeId, onFileOpened }: QuickOpenModalProps) {
  const { t } = useTranslation()
  const selectedPathRef = useRef<string | null>(null)
  const suppressCloseAutoFocusRef = useRef(false)
  const openRef = useRef(open)
  const onFileOpenedRef = useRef(onFileOpened)

  useLayoutEffect(() => {
    openRef.current = open
    onFileOpenedRef.current = onFileOpened
  })

  useEffect(() => {
    if (open) {
      selectedPathRef.current = null
      suppressCloseAutoFocusRef.current = false
    }
  }, [open])

  const flushSelectedPath = useCallback(() => {
    const path = selectedPathRef.current
    if (path === null) return
    selectedPathRef.current = null
    onFileOpenedRef.current?.(path)
  }, [])

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        data-slot="quick-open-modal"
        className="w-[min(560px,calc(100vw-32px))] gap-0 overflow-hidden p-0"
        onCloseAutoFocus={(e) => {
          if (suppressCloseAutoFocusRef.current || selectedPathRef.current !== null) {
            e.preventDefault()
            suppressCloseAutoFocusRef.current = false
            flushSelectedPath()
          } else if (openRef.current) {
            e.preventDefault()
          }
        }}
      >
        <QuickOpenContentUnmountSentinel onUnmount={flushSelectedPath} />
        <DialogTitle className="sr-only">{t('ide.quickOpenTitle')}</DialogTitle>
        <DialogDescription className="sr-only">{t('ide.quickOpenPlaceholder')}</DialogDescription>
        {open && (
          <QuickOpenModalBody
            sessionId={sessionId}
            scopeId={scopeId}
            onClose={() => onOpenChange(false)}
            onDidSelectFile={(relPath) => {
              selectedPathRef.current = relPath
              suppressCloseAutoFocusRef.current = true
            }}
            onResetSelectFile={() => {
              selectedPathRef.current = null
              suppressCloseAutoFocusRef.current = false
            }}
          />
        )}
      </DialogContent>
    </Dialog>
  )
}
