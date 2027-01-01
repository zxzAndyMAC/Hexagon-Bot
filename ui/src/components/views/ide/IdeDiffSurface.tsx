// Lazy-loaded CodeMirror 6 Diff Surface (⌥⌘D · @codemirror/merge).
// Supports unifiedMergeView (inline) & MergeView (side-by-side, auto-downgraded < 760px),
// dual source switch (Working-Tree vs HEAD / Turn Shadow Checkpoint), hunk nav, and AI Review/Fix.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowDown, ArrowUp, Columns2, GitCompareArrows, RotateCcw, Rows2, Sparkles } from 'lucide-react'
import { EditorState } from '@codemirror/state'
import { EditorView, lineNumbers } from '@codemirror/view'
import { MergeView, goToNextChunk, goToPreviousChunk, unifiedMergeView } from '@codemirror/merge'
import type { DiffFileEntry, Sha256Hex, TurnId } from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { IconButton } from '@/components/ui/icon-button'
import { hexagonEditorTheme, hexagonSyntaxHighlighting } from './cm6Theme'

export type IdeDiffLayout = 'inline' | 'split'
export type IdeDiffSource = 'git' | 'checkpoint'

const DIFF_SPLIT_MIN_WIDTH_PX = 760

export interface IdeDiffSurfaceProps {
  relPath: string
  modifiedContent: string
  gitDiffEntry: DiffFileEntry | null
  checkpointDiffEntry: DiffFileEntry | null
  turnId?: TurnId | null
  checkpointAvailable?: boolean
  isLiveTurnRunning?: boolean
  revertingHunkKey?: string | null
  loading?: boolean
  errorMessage?: string | null
  onRetry?: () => void
  onRevertHunk?: (relPath: string, hunkIndex: number, expectedSha256: Sha256Hex) => void
  onAskAiReview: (diffSummary: string) => void
  onClose: () => void
  onOpenGitPanel?: () => void
}

function parseHunkNewStart(header: string): number {
  const m = /\+(\d+)/.exec(header)
  return m ? Math.max(1, Number.parseInt(m[1], 10)) : 1
}

function formatHunkText(hunk: DiffFileEntry['hunks'][number]): string {
  const body = hunk.lines
    .map((l) => `${l.kind === 'added' ? '+' : l.kind === 'removed' ? '-' : ' '}${l.text}`)
    .join('\n')
  return `${hunk.header}\n${body}`
}

/**
 * Reconstructs the pre-change ("original") document text from `modifiedContent` and structured `DiffHunk`s.
 * Falls back cleanly to a hunk-derived before/after pair when line numbers do not align verbatim.
 */
function reconstructDiffPair(
  modifiedContent: string,
  entry: DiffFileEntry | null,
): { original: string; modified: string; added: number; removed: number; hasChanges: boolean } {
  if (!entry || entry.hunks.length === 0) {
    return {
      original: modifiedContent,
      modified: modifiedContent,
      added: entry?.added_lines ?? 0,
      removed: entry?.removed_lines ?? 0,
      hasChanges: false,
    }
  }
  const modLines = modifiedContent.split('\n')
  const origLines: string[] = []
  let modCursor = 1
  let aligned = true

  for (const hunk of entry.hunks) {
    const firstNewLine = hunk.lines.find((l) => typeof l.new_line === 'number')?.new_line
    const targetStart = firstNewLine ?? parseHunkNewStart(hunk.header)
    if (targetStart < modCursor) {
      aligned = false
      break
    }
    while (modCursor < targetStart && modCursor <= modLines.length) {
      origLines.push(modLines[modCursor - 1] ?? '')
      modCursor += 1
    }
    for (const line of hunk.lines) {
      if (line.kind === 'removed') {
        origLines.push(line.text)
      } else if (line.kind === 'added') {
        modCursor += 1
      } else {
        origLines.push(line.text)
        modCursor += 1
      }
    }
  }

  if (aligned) {
    while (modCursor <= modLines.length) {
      origLines.push(modLines[modCursor - 1] ?? '')
      modCursor += 1
    }
    const original = origLines.join('\n')
    return {
      original,
      modified: modifiedContent,
      added: entry.added_lines,
      removed: entry.removed_lines,
      hasChanges: original !== modifiedContent || entry.added_lines > 0 || entry.removed_lines > 0,
    }
  }

  // Fallback: render directly from hunk before/after lines.
  const before: string[] = []
  const after: string[] = []
  for (const hunk of entry.hunks) {
    for (const line of hunk.lines) {
      if (line.kind === 'removed') before.push(line.text)
      else if (line.kind === 'added') after.push(line.text)
      else {
        before.push(line.text)
        after.push(line.text)
      }
    }
  }
  return {
    original: before.join('\n'),
    modified: after.join('\n'),
    added: entry.added_lines,
    removed: entry.removed_lines,
    hasChanges: before.join('\n') !== after.join('\n') || entry.added_lines > 0 || entry.removed_lines > 0,
  }
}

export function IdeDiffSurface({
  relPath,
  modifiedContent,
  gitDiffEntry,
  checkpointDiffEntry,
  turnId = null,
  checkpointAvailable = false,
  isLiveTurnRunning = false,
  revertingHunkKey = null,
  loading = false,
  errorMessage = null,
  onRetry,
  onRevertHunk,
  onAskAiReview,
  onClose,
  onOpenGitPanel,
}: IdeDiffSurfaceProps) {
  const { t } = useTranslation()
  const containerRef = useRef<HTMLDivElement | null>(null)
  const hostRef = useRef<HTMLDivElement | null>(null)
  const unifiedViewRef = useRef<EditorView | null>(null)
  const splitViewRef = useRef<MergeView | null>(null)

  const hasGitHunks = Boolean(gitDiffEntry && gitDiffEntry.hunks.length > 0)
  const hasCheckpoint = Boolean(checkpointDiffEntry && checkpointDiffEntry.hunks.length > 0)
  const [source, setSource] = useState<IdeDiffSource>(hasGitHunks ? 'git' : hasCheckpoint ? 'checkpoint' : 'git')
  const [requestedLayout, setRequestedLayout] = useState<IdeDiffLayout>('inline')
  const [containerWidth, setContainerWidth] = useState<number>(960)

  const effectiveSource: IdeDiffSource =
    source === 'checkpoint' && !hasCheckpoint
      ? 'git'
      : source === 'git' && !hasGitHunks && hasCheckpoint
        ? 'checkpoint'
        : source
  const activeEntry = effectiveSource === 'checkpoint' ? checkpointDiffEntry : gitDiffEntry
  const checkpointHunks = checkpointDiffEntry?.hunks ?? []
  const checkpointSha = checkpointDiffEntry?.current_sha256 ?? null
  const showCheckpointHunkBar = Boolean(
    hasCheckpoint && checkpointAvailable && turnId && onRevertHunk && checkpointHunks.length > 0,
  )
  const splitDisabled = containerWidth < DIFF_SPLIT_MIN_WIDTH_PX
  const effectiveLayout: IdeDiffLayout = splitDisabled ? 'inline' : requestedLayout

  const diffPair = useMemo(
    () => reconstructDiffPair(modifiedContent, activeEntry),
    [modifiedContent, activeEntry],
  )

  useEffect(() => {
    containerRef.current?.focus()
  }, [])

  useEffect(() => {
    const el = containerRef.current
    if (!el) return
    const measure = () => {
      const w = el.clientWidth || el.getBoundingClientRect().width
      if (w > 0) setContainerWidth(w)
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) {
          setContainerWidth(entry.contentRect.width)
        }
      }
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  useEffect(() => {
    const host = hostRef.current
    if (!host) return

    unifiedViewRef.current?.destroy()
    unifiedViewRef.current = null
    splitViewRef.current?.destroy()
    splitViewRef.current = null

    if (!diffPair.hasChanges || loading) return

    const sharedExtensions = [
      hexagonEditorTheme,
      hexagonSyntaxHighlighting,
      lineNumbers(),
      EditorState.readOnly.of(true),
      EditorView.editable.of(false),
    ]

    if (effectiveLayout === 'split') {
      splitViewRef.current = new MergeView({
        parent: host,
        a: {
          doc: diffPair.original,
          extensions: sharedExtensions,
        },
        b: {
          doc: diffPair.modified,
          extensions: sharedExtensions,
        },
        highlightChanges: true,
        gutter: true,
      })
    } else {
      unifiedViewRef.current = new EditorView({
        parent: host,
        state: EditorState.create({
          doc: diffPair.modified,
          extensions: [
            ...sharedExtensions,
            unifiedMergeView({
              original: diffPair.original,
              highlightChanges: true,
              gutter: true,
              mergeControls: false,
            }),
          ],
        }),
      })
    }

    return () => {
      unifiedViewRef.current?.destroy()
      unifiedViewRef.current = null
      splitViewRef.current?.destroy()
      splitViewRef.current = null
    }
  }, [diffPair, effectiveLayout, loading])

  const jumpChunk = (dir: 'prev' | 'next') => {
    const targetView = unifiedViewRef.current ?? splitViewRef.current?.b ?? null
    if (!targetView) return
    if (dir === 'next') goToNextChunk(targetView)
    else goToPreviousChunk(targetView)
  }

  const handleAskAiReview = () => {
    const excerpt = (activeEntry?.hunks ?? [])
      .slice(0, 4)
      .map(formatHunkText)
      .join('\n')
      .slice(0, 2400)
    const prompt = `${t('ide.diffAskAiPrompt', { path: relPath })}\n\`\`\`diff\n${excerpt || `--- a/${relPath}\n+++ b/${relPath}`}\n\`\`\`\n`
    onAskAiReview(prompt)
  }

  return (
    <div
      ref={containerRef}
      data-slot="ide-diff-surface"
      data-ide-diff-layout={effectiveLayout}
      data-ide-diff-source={effectiveSource}
      tabIndex={-1}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          onClose()
        }
      }}
      className="@container flex min-h-0 flex-1 flex-col overflow-hidden bg-surface outline-none"
    >
      {/* Lightweight Diff Sub-Toolbar (container-responsive wrapping & label collapse for <= 280px panes) */}
      <div
        data-slot="ide-diff-toolbar"
        className="flex min-h-8 shrink-0 flex-wrap items-center justify-between gap-x-2 gap-y-1 overflow-x-auto border-b border-line-soft bg-inset px-2.5 py-1 text-[11.5px]"
      >
        <div className="flex shrink-0 items-center gap-2">
          <div className="inline-flex shrink-0 items-center rounded-[var(--r-sm)] bg-surface/70 p-0.5 ring-1 ring-line-soft">
            <button
              type="button"
              data-ide-diff-source-btn="git"
              aria-pressed={effectiveSource === 'git'}
              onClick={() => setSource('git')}
              className={[
                'hx-focus h-5 shrink-0 cursor-pointer whitespace-nowrap rounded-[5px] px-2 text-[11px] font-medium transition-colors',
                effectiveSource === 'git' ? 'bg-hover-2 text-ink' : 'text-ink-3 hover:text-ink',
              ].join(' ')}
            >
              {t('ide.diffSourceGit')}
            </button>
            {hasCheckpoint && (
              <button
                type="button"
                data-ide-diff-source-btn="checkpoint"
                aria-pressed={effectiveSource === 'checkpoint'}
                onClick={() => setSource('checkpoint')}
                className={[
                  'hx-focus h-5 shrink-0 cursor-pointer whitespace-nowrap rounded-[5px] px-2 text-[11px] font-medium transition-colors',
                  effectiveSource === 'checkpoint' ? 'bg-hover-2 text-ink' : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                {t('ide.diffSourceCheckpoint')}
              </button>
            )}
          </div>

          <span data-ide-diff-stats className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap font-mono text-[11px] tabular-nums">
            <span className="text-green-ink">+{diffPair.added}</span>
            <span className="text-red-ink">-{diffPair.removed}</span>
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <div className="inline-flex shrink-0 items-center rounded-[var(--r-sm)] bg-surface/70 p-0.5 ring-1 ring-line-soft">
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              active={effectiveLayout === 'inline'}
              label={t('ide.diffInline')}
              icon={<Rows2 className="size-3 shrink-0" aria-hidden="true" />}
              data-ide-diff-layout-btn="inline"
              onClick={() => setRequestedLayout('inline')}
              className={
                effectiveLayout === 'inline'
                  ? 'h-5 min-w-[24px] rounded-[5px] bg-hover-2 text-[11px] text-ink live:hover:opacity-100'
                  : 'h-5 min-w-[24px] rounded-[5px] text-[11px] text-ink-3'
              }
            />
            <ExpandableIconButton
              size="xs"
              variant="ghost"
              active={effectiveLayout === 'split'}
              disabled={splitDisabled}
              disabledReason={splitDisabled ? t('ide.diffSideBySideNarrowHint') : undefined}
              label={t('ide.diffSideBySide')}
              icon={<Columns2 className="size-3 shrink-0" aria-hidden="true" />}
              data-ide-diff-layout-btn="split"
              onClick={() => {
                if (!splitDisabled) setRequestedLayout('split')
              }}
              className={
                effectiveLayout === 'split'
                  ? 'h-5 min-w-[24px] rounded-[5px] bg-hover-2 text-[11px] text-ink live:hover:opacity-100'
                  : 'h-5 min-w-[24px] rounded-[5px] text-[11px] text-ink-3'
              }
            />
          </div>

          <IconButton
            size="sm"
            label={t('ide.diffPrevHunk')}
            data-ide-diff-prev-hunk
            disabled={!diffPair.hasChanges}
            className="shrink-0"
            onClick={() => jumpChunk('prev')}
          >
            <ArrowUp className="size-3.5" />
          </IconButton>
          <IconButton
            size="sm"
            label={t('ide.diffNextHunk')}
            data-ide-diff-next-hunk
            disabled={!diffPair.hasChanges}
            className="shrink-0"
            onClick={() => jumpChunk('next')}
          >
            <ArrowDown className="size-3.5" />
          </IconButton>

          <ExpandableIconButton
            size="xs"
            variant="default"
            data-ide-diff-ask-ai
            label={t('ide.diffAskAiReview')}
            icon={<Sparkles className="size-[13px] shrink-0" />}
            disabled={!diffPair.hasChanges}
            onClick={handleAskAiReview}
          />
        </div>
      </div>

      {/* Per-hunk CAS revert bar for Turn Shadow Checkpoint hunks (INV-V413-SEC12A-02) */}
      {showCheckpointHunkBar && (
        <div
          data-slot="ide-diff-checkpoint-hunks"
          className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-line-soft bg-canvas/70 px-2.5 py-1.5 text-[11px]"
        >
          <span className="font-medium text-ink-2">
            {t('ide.diffCheckpointHunksTitle', { count: checkpointHunks.length })}
          </span>
          {checkpointHunks.map((hunk, hunkIdx) => {
            const hunkKey = `${relPath}:${hunkIdx}`
            const isRevertingThis = revertingHunkKey === hunkKey
            const canRevert =
              Boolean(checkpointSha) && !isLiveTurnRunning && revertingHunkKey === null
            const title = isLiveTurnRunning
              ? t('diff.revertHunkDisabledRunning')
              : !checkpointSha
                ? t('diff.revertHunkDisabledNoSha')
                : `${t('diff.revertHunk')} (${hunk.header})`
            return (
              <Button
                key={`${hunk.hunk_id}:${hunkIdx}`}
                size="xs"
                variant="ghost"
                data-revert-hunk-btn={hunkKey}
                aria-label={t('diff.revertHunkAria', { path: relPath, index: hunkIdx + 1 })}
                disabled={!canRevert}
                loading={isRevertingThis}
                title={title}
                onClick={() => {
                  if (checkpointSha && onRevertHunk) {
                    onRevertHunk(relPath, hunkIdx, checkpointSha)
                  }
                }}
              >
                <RotateCcw className="size-3" />
                <span className="font-mono">{hunk.header}</span>
              </Button>
            )
          })}
        </div>
      )}

      {/* Diff Content or Honest Error / Empty State */}
      {loading ? (
        <div className="flex flex-1 items-center justify-center p-6 text-[12px] text-ink-3">
          {t('ide.loading')}
        </div>
      ) : errorMessage && !diffPair.hasChanges ? (
        <div
          role="alert"
          data-slot="ide-diff-error"
          className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center"
        >
          <p className="text-[12.5px] text-red-ink">{errorMessage}</p>
          <div className="flex items-center gap-2">
            {onRetry && (
              <Button size="xs" variant="default" data-ide-diff-retry onClick={onRetry}>
                {t('common.retry')}
              </Button>
            )}
            <Button size="xs" variant="primary" data-ide-diff-return-edit onClick={onClose}>
              {t('ide.diffReturnEdit')}
            </Button>
          </div>
        </div>
      ) : !diffPair.hasChanges ? (
        <div
          data-slot="ide-diff-empty"
          className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center"
        >
          <span className="grid size-9 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-3 ring-1 ring-line-soft">
            <GitCompareArrows className="size-4" aria-hidden="true" />
          </span>
          <p className="text-[12.5px] text-ink-2">{t('ide.diffNoChanges')}</p>
          <div className="flex items-center gap-2">
            {onOpenGitPanel && (
              <Button size="xs" variant="default" data-ide-diff-open-git onClick={onOpenGitPanel}>
                {t('ide.diffViewAllChanges')}
              </Button>
            )}
            <Button size="xs" variant="primary" data-ide-diff-return-edit onClick={onClose}>
              {t('ide.diffReturnEdit')}
            </Button>
          </div>
        </div>
      ) : (
        <div ref={hostRef} data-slot="ide-diff-cm6-host" className="min-h-0 flex-1 overflow-auto" />
      )}
    </div>
  )
}

export default IdeDiffSurface
