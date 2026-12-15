// Wave 3.2B-1 Global Cross-Session FTS5 Search Modal (Cmd+Shift+F / Ctrl+Shift+F, <= 300 lines, D37 neutral).
// Safe UTF-16 TextHighlightRange renderer using pure React nodes (zero raw HTML injection).
import { Fragment, useEffect, useRef, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { MessageSquare, Search } from 'lucide-react'
import type { HistorySearchDocKind, TextHighlightRange } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Kbd } from '@/components/ui/kbd'

/**
 * Safely slices `snippet` by half-open UTF-16 `TextHighlightRange` intervals into React nodes.
 * Clamps bounds, sorts, merges overlapping ranges, and NEVER uses raw HTML injection.
 */
export function renderHighlightedSnippet(snippet: string, ranges: TextHighlightRange[]): ReactNode {
  if (!snippet || !ranges || ranges.length === 0) return snippet
  const clamped = ranges
    .map((r) => ({
      start: Math.max(0, Math.min(snippet.length, Math.trunc(r.start_utf16))),
      end: Math.max(0, Math.min(snippet.length, Math.trunc(r.end_utf16))),
    }))
    .filter((r) => r.start < r.end)
    .sort((a, b) => a.start - b.start || a.end - b.end)

  if (clamped.length === 0) return snippet

  const merged: { start: number; end: number }[] = []
  for (const r of clamped) {
    const prev = merged[merged.length - 1]
    if (prev && r.start <= prev.end) {
      prev.end = Math.max(prev.end, r.end)
    } else {
      merged.push({ ...r })
    }
  }

  const nodes: ReactNode[] = []
  let cursor = 0
  for (let i = 0; i < merged.length; i += 1) {
    const { start, end } = merged[i]
    if (start > cursor) {
      nodes.push(<Fragment key={`t-${i}`}>{snippet.slice(cursor, start)}</Fragment>)
    }
    nodes.push(
      <mark
        key={`m-${i}`}
        className="rounded-[3px] bg-hover-2 px-0.5 font-semibold text-ink ring-1 ring-line-strong"
      >
        {snippet.slice(start, end)}
      </mark>,
    )
    cursor = end
  }
  if (cursor < snippet.length) {
    nodes.push(<Fragment key="t-end">{snippet.slice(cursor)}</Fragment>)
  }
  return nodes
}

function docKindLabelKey(kind: HistorySearchDocKind): string {
  if (kind === 'title') return 'search.docKindTitle'
  if (kind === 'user_message') return 'search.docKindUser'
  return 'search.docKindAssistant'
}

function formatHitDate(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleDateString([], { month: 'short', day: 'numeric' })
  } catch {
    return ''
  }
}

function GlobalSearchModalBody() {
  const { t } = useTranslation()
  const searchQuery = useAppStore((s) => s.searchQuery)
  const setSearchQuery = useAppStore((s) => s.setSearchQuery)
  const searchScope = useAppStore((s) => s.searchScope)
  const setSearchScope = useAppStore((s) => s.setSearchScope)
  const searchIncludeArchived = useAppStore((s) => s.searchIncludeArchived)
  const setSearchIncludeArchived = useAppStore((s) => s.setSearchIncludeArchived)
  const searchHits = useAppStore((s) => s.searchHits)
  const searchTotalHits = useAppStore((s) => s.searchTotalHits)
  const searchHasMore = useAppStore((s) => s.searchHasMore)
  const searchElapsedMs = useAppStore((s) => s.searchElapsedMs)
  const searchLoading = useAppStore((s) => s.searchLoading)
  const searchError = useAppStore((s) => s.searchError)
  const executeHistorySearch = useAppStore((s) => s.executeHistorySearch)
  const loadMoreHistorySearch = useAppStore((s) => s.loadMoreHistorySearch)
  const jumpToSearchHit = useAppStore((s) => s.jumpToSearchHit)

  const [activeIndex, setActiveIndex] = useState(0)
  const inputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    inputRef.current?.focus()
  }, [])

  useEffect(() => {
    setActiveIndex((cur) => (searchHits.length === 0 ? 0 : Math.min(cur, searchHits.length - 1)))
  }, [searchHits.length])

  const activeHitId = searchHits[activeIndex]
    ? `global-search-hit-${activeIndex}`
    : undefined

  return (
    <div className="flex max-h-[min(78vh,620px)] flex-col overflow-hidden">
      {/* Search Input Row */}
      <div className="flex items-center gap-2 border-b border-line-soft px-3.5 py-2.5">
        <Input
          ref={inputRef}
          autoFocus
          data-global-search-input
          value={searchQuery}
          aria-label={t('search.placeholder')}
          aria-activedescendant={activeHitId}
          placeholder={t('search.placeholder')}
          leading={<Search className="size-3.5 text-ink-3" />}
          onChange={(e) => {
            setActiveIndex(0)
            setSearchQuery(e.target.value)
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown') {
              e.preventDefault()
              if (searchHits.length > 0) setActiveIndex((i) => (i + 1) % searchHits.length)
            } else if (e.key === 'ArrowUp') {
              e.preventDefault()
              if (searchHits.length > 0) setActiveIndex((i) => (i - 1 + searchHits.length) % searchHits.length)
            } else if (e.key === 'Enter') {
              e.preventDefault()
              const hit = searchHits[activeIndex]
              if (hit) {
                void jumpToSearchHit(hit)
              } else {
                void executeHistorySearch({ append: false })
              }
            }
          }}
          className="h-8 flex-1 text-[13px]"
        />
        <Kbd>Esc</Kbd>
      </div>

      {/* Filter & Metrics Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line-soft bg-page/60 px-3.5 py-1.5 text-[11.5px]">
        <div className="flex items-center gap-1.5">
          <div className="inline-flex rounded-[7px] bg-inset p-0.5 ring-1 ring-line-soft" role="group" aria-label={t('search.scopeLabel')}>
            <button
              type="button"
              data-search-scope="all"
              onClick={() => setSearchScope('all')}
              className={[
                'cursor-pointer rounded-[5px] px-2 py-0.5 text-[11px] transition-colors',
                searchScope === 'all' ? 'bg-surface font-medium text-ink shadow-[var(--shadow-sm)]' : 'text-ink-3 hover:text-ink',
              ].join(' ')}
            >
              {t('search.scopeAll')}
            </button>
            <button
              type="button"
              data-search-scope="current_workspace"
              onClick={() => setSearchScope('current_workspace')}
              className={[
                'cursor-pointer rounded-[5px] px-2 py-0.5 text-[11px] transition-colors',
                searchScope === 'current_workspace'
                  ? 'bg-surface font-medium text-ink shadow-[var(--shadow-sm)]'
                  : 'text-ink-3 hover:text-ink',
              ].join(' ')}
            >
              {t('search.scopeCurrentWorkspace')}
            </button>
          </div>

          <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-[7px] px-2 py-0.5 text-[11px] text-ink-2 hover:bg-hover select-none">
            <input
              type="checkbox"
              data-search-include-archived
              checked={searchIncludeArchived}
              onChange={(e) => setSearchIncludeArchived(e.target.checked)}
              className="accent-[var(--accent-strong)]"
            />
            <span>{t('search.includeArchived')}</span>
          </label>
        </div>

        <div className="flex items-center gap-2 font-mono text-[10.5px] text-ink-3 tabular-nums" data-search-metrics>
          {searchLoading ? (
            <span>{t('search.searching')}</span>
          ) : searchQuery.trim().length > 0 ? (
            <>
              <span>{t('search.hitCount', { count: searchTotalHits })}</span>
              {searchElapsedMs != null && <span>· {searchElapsedMs} ms</span>}
            </>
          ) : null}
        </div>
      </div>

      {/* Results List */}
      <div role="listbox" aria-label={t('search.resultsLabel')} className="min-h-[200px] flex-1 overflow-y-auto p-2">
        {searchError ? (
          <div className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset px-3 py-2.5 text-[12px] text-red-ink">
            {searchError}
          </div>
        ) : searchQuery.trim().length === 0 ? (
          <div className="flex flex-col items-center justify-center gap-1.5 py-10 text-center text-[12px] text-ink-3">
            <Search className="size-4 text-ink-3" />
            <span>{t('search.emptyPrompt')}</span>
          </div>
        ) : searchHits.length === 0 && !searchLoading ? (
          <div className="py-10 text-center text-[12px] text-ink-3" data-search-no-results>
            {t('search.noResults')}
          </div>
        ) : (
          <div className="flex flex-col gap-1">
            {searchHits.map((hit, idx) => {
              const isActive = idx === activeIndex
              return (
                <button
                  key={`${hit.session_id}:${hit.seq}:${hit.doc_kind}:${idx}`}
                  id={`global-search-hit-${idx}`}
                  type="button"
                  role="option"
                  aria-selected={isActive}
                  data-search-hit-index={idx}
                  data-search-hit-session={hit.session_id}
                  data-search-hit-seq={hit.seq}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => void jumpToSearchHit(hit)}
                  className={[
                    'hx-focus flex w-full cursor-pointer flex-col gap-1 rounded-[var(--r-sm)] px-3 py-2 text-left transition-colors',
                    isActive ? 'bg-hover-2 text-ink' : 'hover:bg-hover text-ink-2',
                  ].join(' ')}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <MessageSquare className="size-3 shrink-0 text-ink-3" />
                      <span className="truncate text-[12.5px] font-medium text-ink">{hit.session_title}</span>
                      <Badge variant="neutral" className="h-[18px] px-1.5 text-[10px]">
                        {t(docKindLabelKey(hit.doc_kind))}
                      </Badge>
                    </div>
                    <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
                      {hit.seq > 0 ? `#${hit.seq} · ` : ''}
                      {formatHitDate(hit.timestamp_ms)}
                    </span>
                  </div>
                  <p className="line-clamp-2 text-[12px] leading-relaxed text-ink-2" data-search-hit-snippet>
                    {renderHighlightedSnippet(hit.snippet, hit.highlight_ranges)}
                  </p>
                </button>
              )
            })}
            {searchHasMore && (
              <div className="pt-1.5 text-center">
                <Button
                  size="xs"
                  variant="ghost"
                  loading={searchLoading}
                  data-search-load-more
                  onClick={() => void loadMoreHistorySearch()}
                >
                  {t('search.loadMore')}
                </Button>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  )
}

export function GlobalSearchModal() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.searchModalOpen)
  const setOpen = useAppStore((s) => s.setSearchModalOpen)

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        className="w-[min(620px,calc(100vw-32px))] gap-0 overflow-hidden p-0"
        data-slot="global-search-modal"
      >
        <DialogTitle className="sr-only">{t('search.title')}</DialogTitle>
        <DialogDescription className="sr-only">{t('search.placeholder')}</DialogDescription>
        {open && <GlobalSearchModalBody />}
      </DialogContent>
    </Dialog>
  )
}
