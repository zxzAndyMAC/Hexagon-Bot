// V38-UI-GIT-SEARCH Workspace Code Search Sidebar Pane (⇧⌘F inside IDE workbench).
// Supports case-sensitive (Aa), regex (.* with ReDoS pre-check), collapsible include/exclude globs,
// file-grouped collapsible results, bounds-safe UTF-16 highlights, and click-to-jump (path, line, col).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronRight, Filter, Search } from 'lucide-react'
import type { SessionId, WorkspaceCodeMatch, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectGitSearchBucket } from '@/stores/gitSearchSlice'
import { renderHighlightedSnippet } from '@/lib/highlightSnippet'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'

export interface WorkspaceSearchPaneProps {
  sessionId: SessionId | null
  scopeId: WorkspaceScopeId | null
  focusNonce: number
}

interface GroupedFileMatches {
  relPath: string
  fileName: string
  dirPart: string
  matches: WorkspaceCodeMatch[]
}

export function WorkspaceSearchPane({ sessionId, scopeId, focusNonce }: WorkspaceSearchPaneProps) {
  const { t } = useTranslation()
  const gitSearchByScope = useAppStore((s) => s.gitSearchByScope)
  const searchWorkspaceCode = useAppStore((s) => s.searchWorkspaceCode)
  const openFileAtLocation = useAppStore((s) => s.openFileAtLocation)

  const bucket = selectGitSearchBucket(gitSearchByScope, scopeId)
  const [query, setQuery] = useState(bucket.codeSearchQuery)
  const [caseSensitive, setCaseSensitive] = useState(bucket.codeSearchCaseSensitive)
  const [isRegex, setIsRegex] = useState(bucket.codeSearchIsRegex)
  const [includeGlob, setIncludeGlob] = useState(bucket.codeSearchIncludeGlob)
  const [excludeGlob, setExcludeGlob] = useState(bucket.codeSearchExcludeGlob)
  const [filtersOpen, setFiltersOpen] = useState(false)
  const [collapsedFiles, setCollapsedFiles] = useState<Record<string, boolean>>({})
  const [syncedScopeId, setSyncedScopeId] = useState<WorkspaceScopeId | null>(scopeId)
  const inputRef = useRef<HTMLInputElement | null>(null)

  if (scopeId !== syncedScopeId) {
    setSyncedScopeId(scopeId)
    setQuery(bucket.codeSearchQuery)
    setCaseSensitive(bucket.codeSearchCaseSensitive)
    setIsRegex(bucket.codeSearchIsRegex)
    setIncludeGlob(bucket.codeSearchIncludeGlob)
    setExcludeGlob(bucket.codeSearchExcludeGlob)
    setCollapsedFiles({})
  }

  useEffect(() => {
    if (focusNonce > 0) {
      requestAnimationFrame(() => {
        inputRef.current?.focus()
        inputRef.current?.select()
      })
    }
  }, [focusNonce])

  const runSearch = (overrides?: {
    query?: string
    caseSensitive?: boolean
    isRegex?: boolean
    includeGlob?: string
    excludeGlob?: string
  }) => {
    if (!scopeId) return
    void searchWorkspaceCode(scopeId, {
      query: overrides?.query ?? query,
      caseSensitive: overrides?.caseSensitive ?? caseSensitive,
      isRegex: overrides?.isRegex ?? isRegex,
      includeGlob: overrides?.includeGlob ?? includeGlob,
      excludeGlob: overrides?.excludeGlob ?? excludeGlob,
    })
  }

  const grouped = useMemo<GroupedFileMatches[]>(() => {
    const map = new Map<string, WorkspaceCodeMatch[]>()
    for (const m of bucket.codeSearchMatches) {
      const list = map.get(m.rel_path)
      if (list) list.push(m)
      else map.set(m.rel_path, [m])
    }
    return [...map.entries()].map(([relPath, matches]) => {
      const slash = relPath.lastIndexOf('/')
      return {
        relPath,
        fileName: slash === -1 ? relPath : relPath.slice(slash + 1),
        dirPart: slash === -1 ? '' : relPath.slice(0, slash),
        matches,
      }
    })
  }, [bucket.codeSearchMatches])

  return (
    <div data-slot="workspace-search-pane" className="flex min-h-0 flex-1 flex-col gap-2">
      <form
        className="flex flex-col gap-1.5"
        onSubmit={(e) => {
          e.preventDefault()
          runSearch()
        }}
      >
        <Input
          ref={inputRef}
          data-workspace-search-input
          value={query}
          disabled={!scopeId}
          aria-label={t('ide.searchPlaceholder')}
          placeholder={t('ide.searchPlaceholder')}
          leading={<Search className="size-3.5 text-ink-3" />}
          onChange={(e) => {
            const next = e.target.value
            setQuery(next)
            runSearch({ query: next })
          }}
          className="h-7 text-[11.5px]"
        />

        <div className="flex items-center justify-between gap-1">
          <div className="flex items-center gap-1">
            <button
              type="button"
              data-workspace-search-case
              aria-pressed={caseSensitive}
              aria-label={t('ide.findCaseSensitive')}
              title={t('ide.findCaseSensitive')}
              disabled={!scopeId}
              onClick={() => {
                const next = !caseSensitive
                setCaseSensitive(next)
                runSearch({ caseSensitive: next })
              }}
              className={[
                'hx-focus h-6 cursor-pointer rounded-[5px] px-1.5 font-mono text-[11px] transition-colors disabled:opacity-45',
                caseSensitive ? 'bg-hover-2 font-semibold text-ink ring-1 ring-line' : 'text-ink-3 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              Aa
            </button>
            <button
              type="button"
              data-workspace-search-regex
              aria-pressed={isRegex}
              aria-label={t('ide.findRegex')}
              title={t('ide.findRegex')}
              disabled={!scopeId}
              onClick={() => {
                const next = !isRegex
                setIsRegex(next)
                runSearch({ isRegex: next })
              }}
              className={[
                'hx-focus h-6 cursor-pointer rounded-[5px] px-1.5 font-mono text-[11px] transition-colors disabled:opacity-45',
                isRegex ? 'bg-hover-2 font-semibold text-ink ring-1 ring-line' : 'text-ink-3 hover:bg-hover hover:text-ink',
              ].join(' ')}
            >
              .*
            </button>
          </div>

          <button
            type="button"
            data-workspace-search-filters-toggle
            aria-expanded={filtersOpen}
            aria-label={t('ide.searchFiltersToggle')}
            title={t('ide.searchFiltersToggle')}
            disabled={!scopeId}
            onClick={() => setFiltersOpen((v) => !v)}
            className={[
              'hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded-[5px] px-1.5 text-[11px] transition-colors disabled:opacity-45',
              filtersOpen || includeGlob.trim() || excludeGlob.trim()
                ? 'bg-hover-2 text-ink ring-1 ring-line'
                : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <Filter className="size-3" />
            <span>{t('ide.searchFilters')}</span>
          </button>
        </div>

        {filtersOpen && (
          <div data-slot="workspace-search-filters" className="flex flex-col gap-1 rounded-[var(--r-xs)] bg-inset p-1.5 ring-1 ring-line-soft">
            <Input
              data-workspace-search-include
              value={includeGlob}
              disabled={!scopeId}
              aria-label={t('ide.searchIncludeGlob')}
              placeholder={t('ide.searchIncludePlaceholder')}
              onChange={(e) => {
                const next = e.target.value
                setIncludeGlob(next)
                runSearch({ includeGlob: next })
              }}
              className="h-6 font-mono text-[11px]"
            />
            <Input
              data-workspace-search-exclude
              value={excludeGlob}
              disabled={!scopeId}
              aria-label={t('ide.searchExcludeGlob')}
              placeholder={t('ide.searchExcludePlaceholder')}
              onChange={(e) => {
                const next = e.target.value
                setExcludeGlob(next)
                runSearch({ excludeGlob: next })
              }}
              className="h-6 font-mono text-[11px]"
            />
          </div>
        )}
      </form>

      {bucket.codeSearchError && (
        <p
          role="alert"
          data-workspace-search-error
          className="rounded-[var(--r-xs)] border-l-2 border-l-[var(--red)] bg-inset px-2 py-1.5 text-[11px] text-red-ink"
        >
          {bucket.codeSearchError}
        </p>
      )}

      {query.trim().length > 0 && !bucket.codeSearchError && (
        <div
          data-workspace-search-summary
          className="flex flex-wrap items-center justify-between gap-1 px-0.5 font-mono text-[10.5px] text-ink-3 tabular-nums"
        >
          <span>
            {bucket.codeSearchLoading
              ? t('search.searching')
              : t('ide.searchResultCount', {
                  matches: t('ide.searchMatchesPart', { count: bucket.codeSearchMatches.length }),
                  files: t('ide.searchFilesPart', { count: grouped.length }),
                })}
          </span>
          {bucket.codeSearchTruncated && (
            <Badge variant="neutral" data-workspace-search-truncated className="h-[17px] px-1.5 text-[10px]">
              {t('ide.searchTruncated')}
            </Badge>
          )}
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto">
        {!scopeId ? (
          <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.unboundHint')}</p>
        ) : query.trim().length === 0 ? (
          <p className="px-2 py-4 text-center text-[11.5px] text-ink-3">{t('ide.searchEmptyPrompt')}</p>
        ) : grouped.length === 0 && !bucket.codeSearchLoading && !bucket.codeSearchError ? (
          <p data-workspace-search-empty className="px-2 py-4 text-center text-[11.5px] text-ink-3">
            {t('ide.searchNoMatches')}
          </p>
        ) : (
          <div className="flex flex-col gap-1">
            {grouped.map((group) => {
              const isCollapsed = Boolean(collapsedFiles[group.relPath])
              return (
                <div key={group.relPath} data-workspace-search-group={group.relPath} className="flex flex-col">
                  <button
                    type="button"
                    data-workspace-search-group-toggle={group.relPath}
                    aria-expanded={!isCollapsed}
                    onClick={() =>
                      setCollapsedFiles((prev) => ({ ...prev, [group.relPath]: !prev[group.relPath] }))
                    }
                    className="hx-focus flex h-6 w-full cursor-pointer items-center gap-1 rounded-[5px] px-1 text-left text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink"
                  >
                    {isCollapsed ? (
                      <ChevronRight className="size-3 shrink-0 text-ink-3" />
                    ) : (
                      <ChevronDown className="size-3 shrink-0 text-ink-3" />
                    )}
                    <FileTypeIcon name={group.fileName} kind="file" size={13} />
                    <span className="truncate font-medium text-ink">{group.fileName}</span>
                    {group.dirPart && <span className="min-w-0 flex-1 truncate font-mono text-[10px] text-ink-3">{group.dirPart}</span>}
                    <span className="ml-auto shrink-0 rounded-full bg-inset px-1.5 font-mono text-[10px] text-ink-3 tabular-nums">
                      {group.matches.length}
                    </span>
                  </button>

                  {!isCollapsed && (
                    <div className="flex flex-col pl-4">
                      {group.matches.map((m, idx) => (
                        <button
                          key={`${m.rel_path}:${m.line_number}:${m.column_utf16}:${idx}`}
                          type="button"
                          data-workspace-search-hit={`${m.rel_path}:${m.line_number}:${m.column_utf16}`}
                          onClick={() => {
                            if (sessionId && scopeId) {
                              // B2: Protocol WorkspaceCodeMatch.column_utf16 is 0-based; openFileAtLocation expects 1-based col.
                              void openFileAtLocation(
                                sessionId,
                                scopeId,
                                m.rel_path,
                                m.line_number,
                                m.column_utf16 + 1,
                              )
                            }
                          }}
                          className="hx-focus flex w-full cursor-pointer items-baseline gap-1.5 rounded-[5px] px-1.5 py-0.5 text-left font-mono text-[11px] text-ink-2 hover:bg-hover hover:text-ink"
                        >
                          <span className="w-7 shrink-0 text-right text-[10px] text-ink-3 tabular-nums">
                            {m.line_number}
                          </span>
                          <span className="min-w-0 flex-1 truncate">
                            {renderHighlightedSnippet(m.line_text, m.highlight_ranges ?? [])}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>
    </div>
  )
}
