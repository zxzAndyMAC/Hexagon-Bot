// Floating top-right D37 Find & Replace Bar driven strictly via @codemirror/search state APIs.
// NEVER mounts CM6's default bottom search panel. Enforces INV-V38-IDE-02 ReDoS protection
// (pattern <= 256 chars, static backtracking check, <= 5,000 match cap).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Replace, ReplaceAll, X } from 'lucide-react'
import {
  SearchQuery,
  findNext,
  findPrevious,
  replaceAll,
  replaceNext,
  setSearchQuery,
} from '@codemirror/search'
import type { EditorView } from '@codemirror/view'
import { isMac, matches } from '@/keymap'
import { IconButton } from '@/components/ui/icon-button'
import { Button } from '@/components/ui/button'
import { MAX_FIND_MATCHES, validateSafeFindRegex, type RegexSafetyError } from './regexSafety'

export interface IdeFindBarProps {
  view: EditorView | null
  stateKey: string
  docRevision: number
  open: boolean
  replaceExpanded: boolean
  readOnly: boolean
  initialQuery?: string
  focusNonce: number
  onToggleReplace: () => void
  onExpandReplace: () => void
  onClose: () => void
}

interface MatchCounts {
  current: number
  total: number
  capped: boolean
}

function countQueryMatches(view: EditorView, query: SearchQuery): MatchCounts {
  if (!query.search) return { current: 0, total: 0, capped: false }
  const { from: selFrom, to: selTo } = view.state.selection.main
  let total = 0
  let current = 0
  let capped = false
  try {
    const cursor = query.getCursor(view.state.doc)
    while (true) {
      const next = cursor.next()
      if (next.done) break
      total += 1
      if (next.value.from === selFrom && next.value.to === selTo) {
        current = total
      } else if (current === 0 && next.value.from >= selFrom) {
        current = total
      }
      if (total > MAX_FIND_MATCHES) {
        capped = true
        total = MAX_FIND_MATCHES
        break
      }
    }
  } catch {
    return { current: 0, total: 0, capped: false }
  }
  return { current: total > 0 ? Math.max(1, current) : 0, total, capped }
}

export function IdeFindBar({
  view,
  stateKey,
  docRevision,
  open,
  replaceExpanded,
  readOnly,
  initialQuery,
  focusNonce,
  onToggleReplace,
  onExpandReplace,
  onClose,
}: IdeFindBarProps) {
  const { t } = useTranslation()
  const [searchText, setSearchText] = useState('')
  const [replaceText, setReplaceText] = useState('')
  const [caseSensitive, setCaseSensitive] = useState(false)
  const [wholeWord, setWholeWord] = useState(false)
  const [regexp, setRegexp] = useState(false)
  const [matchTick, setMatchTick] = useState(0)
  const [lastSeedNonce, setLastSeedNonce] = useState(0)
  const findInputRef = useRef<HTMLInputElement | null>(null)

  if (open && focusNonce !== lastSeedNonce) {
    setLastSeedNonce(focusNonce)
    if (initialQuery && initialQuery.length > 0 && !initialQuery.includes('\n')) {
      setSearchText(initialQuery.slice(0, 256))
    }
  }

  useEffect(() => {
    if (!open) return
    requestAnimationFrame(() => {
      findInputRef.current?.focus()
      findInputRef.current?.select()
    })
  }, [open, focusNonce])

  const regexError: RegexSafetyError | null = useMemo(() => {
    if (!open || !searchText || !regexp) return null
    const safety = validateSafeFindRegex(searchText)
    return safety.ok ? null : safety.reason
  }, [open, searchText, regexp])

  const activeQuery = useMemo(() => {
    if (!open || !searchText || regexError) return null
    return new SearchQuery({
      search: searchText,
      replace: replaceText,
      caseSensitive,
      wholeWord,
      regexp,
    })
  }, [open, searchText, replaceText, caseSensitive, wholeWord, regexp, regexError])

  const hadActiveQueryRef = useRef(false)
  useEffect(() => {
    if (!view) return
    if (!activeQuery) {
      if (hadActiveQueryRef.current) {
        hadActiveQueryRef.current = false
        view.dispatch({ effects: setSearchQuery.of(new SearchQuery({ search: '' })) })
      }
      return
    }
    hadActiveQueryRef.current = true
    view.dispatch({ effects: setSearchQuery.of(activeQuery) })
  }, [view, activeQuery, stateKey, docRevision])

  const counts = useMemo<MatchCounts>(() => {
    void matchTick
    void stateKey
    void docRevision
    if (!view || !activeQuery) return { current: 0, total: 0, capped: false }
    return countQueryMatches(view, activeQuery)
  }, [view, activeQuery, stateKey, docRevision, matchTick])

  const handleNext = () => {
    if (!view || !activeQuery) return
    findNext(view)
    setMatchTick((n) => n + 1)
  }

  const handlePrev = () => {
    if (!view || !activeQuery) return
    findPrevious(view)
    setMatchTick((n) => n + 1)
  }

  const handleReplace = () => {
    if (!view || readOnly || !activeQuery) return
    replaceNext(view)
    setMatchTick((n) => n + 1)
  }

  const handleReplaceAll = () => {
    if (!view || readOnly || !activeQuery) return
    replaceAll(view)
    setMatchTick((n) => n + 1)
  }

  const handleClose = () => {
    onClose()
    requestAnimationFrame(() => view?.focus())
  }

  if (!open) return null

  const errorMessage =
    regexError === 'too_long'
      ? t('ide.findRegexTooLong')
      : regexError === 'unsafe_backtracking'
        ? t('ide.findRegexUnsafe')
        : regexError === 'invalid_syntax'
          ? t('ide.findRegexInvalid')
          : counts.capped
            ? t('ide.findMatchesTruncated')
            : null

  const noMatch = Boolean(searchText) && !regexError && counts.total === 0

  return (
    <div
      data-slot="ide-find-bar"
      role="region"
      aria-label={t('ide.find')}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          handleClose()
        } else if (matches(e, 'alt+mod+F', isMac)) {
          e.preventDefault()
          e.stopPropagation()
          onExpandReplace()
        } else if (matches(e, 'mod+F', isMac)) {
          e.preventDefault()
          e.stopPropagation()
          findInputRef.current?.focus()
          findInputRef.current?.select()
        }
      }}
      className="absolute top-2 right-3 z-20 flex w-[336px] flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-2 text-[12px] text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line-strong"
    >
      {/* Find Row */}
      <div className="flex items-center gap-1">
        <IconButton
          size="sm"
          label={replaceExpanded ? t('ide.hideReplace') : t('ide.showReplace')}
          data-ide-find-toggle-replace
          onClick={onToggleReplace}
        >
          {replaceExpanded ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
        </IconButton>

        <div className="flex min-w-0 flex-1 items-center gap-0.5 rounded-[var(--r-sm)] bg-inset px-1.5 py-0.5 ring-1 ring-line focus-within:ring-line-strong">
          <input
            ref={findInputRef}
            type="text"
            value={searchText}
            data-ide-find-input
            aria-label={t('ide.findPlaceholder')}
            placeholder={t('ide.findPlaceholder')}
            onChange={(e) => setSearchText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                if (e.shiftKey) handlePrev()
                else handleNext()
              }
            }}
            className="h-6 min-w-0 flex-1 bg-transparent font-mono text-[11.5px] text-ink outline-none placeholder:text-ink-3"
          />

          <button
            type="button"
            data-ide-find-opt="case"
            aria-pressed={caseSensitive}
            aria-label={t('ide.findCaseSensitive')}
            title={t('ide.findCaseSensitive')}
            onClick={() => setCaseSensitive((v) => !v)}
            className={[
              'hx-focus flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-[4px] font-mono text-[10.5px] font-medium transition-colors',
              caseSensitive ? 'bg-hover-2 text-ink ring-1 ring-line' : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            Aa
          </button>

          <button
            type="button"
            data-ide-find-opt="word"
            aria-pressed={wholeWord}
            aria-label={t('ide.findWholeWord')}
            title={t('ide.findWholeWord')}
            onClick={() => setWholeWord((v) => !v)}
            className={[
              'hx-focus flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-[4px] font-mono text-[10px] font-medium transition-colors',
              wholeWord ? 'bg-hover-2 text-ink ring-1 ring-line' : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            ab
          </button>

          <button
            type="button"
            data-ide-find-opt="regex"
            aria-pressed={regexp}
            aria-label={t('ide.findRegex')}
            title={t('ide.findRegex')}
            onClick={() => setRegexp((v) => !v)}
            className={[
              'hx-focus flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded-[4px] font-mono text-[10.5px] font-medium transition-colors',
              regexp ? 'bg-hover-2 text-ink ring-1 ring-line' : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            .*
          </button>
        </div>

        <span
          data-ide-find-count
          className={[
            'min-w-[42px] shrink-0 text-right font-mono text-[11px] tabular-nums',
            noMatch || regexError ? 'text-red-ink' : 'text-ink-3',
          ].join(' ')}
        >
          {searchText && !regexError
            ? counts.capped
              ? `${counts.current}/${counts.total}+`
              : `${counts.current} / ${counts.total}`
            : '0 / 0'}
        </span>

        <IconButton size="sm" label={t('ide.findPrev')} data-ide-find-prev onClick={handlePrev}>
          <ArrowUp className="size-3.5" />
        </IconButton>
        <IconButton size="sm" label={t('ide.findNext')} data-ide-find-next onClick={handleNext}>
          <ArrowDown className="size-3.5" />
        </IconButton>
        <IconButton size="sm" label={t('common.close')} data-ide-find-close onClick={handleClose}>
          <X className="size-3.5" />
        </IconButton>
      </div>

      {/* Replace Row */}
      {replaceExpanded && (
        <div className="flex items-center gap-1 pl-7">
          <div className="flex min-w-0 flex-1 items-center rounded-[var(--r-sm)] bg-inset px-1.5 py-0.5 ring-1 ring-line focus-within:ring-line-strong">
            <input
              type="text"
              value={replaceText}
              disabled={readOnly}
              data-ide-replace-input
              aria-label={t('ide.replacePlaceholder')}
              placeholder={t('ide.replacePlaceholder')}
              onChange={(e) => setReplaceText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault()
                  if (e.altKey && (e.metaKey || e.ctrlKey)) handleReplaceAll()
                  else handleReplace()
                }
              }}
              className="h-6 min-w-0 flex-1 bg-transparent font-mono text-[11.5px] text-ink outline-none placeholder:text-ink-3 disabled:opacity-50"
            />
          </div>
          <Button
            size="xs"
            variant="ghost"
            disabled={readOnly || !searchText || Boolean(regexError)}
            data-ide-replace-one
            onClick={handleReplace}
          >
            <Replace className="size-3" />
            <span>{t('ide.replace')}</span>
          </Button>
          <Button
            size="xs"
            variant="ghost"
            disabled={readOnly || !searchText || Boolean(regexError)}
            data-ide-replace-all
            onClick={handleReplaceAll}
          >
            <ReplaceAll className="size-3" />
            <span>{t('ide.replaceAll')}</span>
          </Button>
        </div>
      )}

      {/* ReDoS / Syntax / Truncation Warning */}
      {errorMessage && (
        <div
          role="status"
          data-ide-find-warning={regexError ?? 'truncated'}
          className={[
            'pl-7 text-[11px] leading-snug',
            regexError ? 'text-red-ink' : 'text-ink-3',
          ].join(' ')}
        >
          {errorMessage}
        </div>
      )}
    </div>
  )
}
