// W33A Focused Diff Hunk Block (<= 300L): single-hunk CAS revert + hover/focus `+` inline @diff-comment form.
// Pure D37 neutral surfaces, zero modal dialogs, natural unmount reset via parent key (0 set-state-in-effect).
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Plus, RotateCcw } from 'lucide-react'
import {
  MAX_DIFF_ANNOTATION_COMMENT_BYTES,
  MAX_DIFF_ANNOTATIONS_PER_MESSAGE,
  type DiffAnnotationRef,
  type DiffAnnotationSide,
  type DiffHunk,
  type DiffLine,
  type Sha256Hex,
  type TurnId,
} from '@hexagon/protocol-ts'
import { diffCommentUtf8Bytes, normalizeDiffCommentText } from '@/stores/workbenchSlice'
import type { PendingDiffAnnotation } from '@/stores/w3Types'
import { Button } from '@/components/ui/button'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

interface ActiveLineTarget {
  lineKey: string
  side: DiffAnnotationSide
  lineNumber: number
}

function resolveLineTarget(ln: DiffLine): { side: DiffAnnotationSide; lineNumber: number } | null {
  if (ln.kind === 'removed' && ln.old_line != null && ln.old_line >= 1) return { side: 'old', lineNumber: ln.old_line }
  if (ln.new_line != null && ln.new_line >= 1) return { side: 'new', lineNumber: ln.new_line }
  if (ln.old_line != null && ln.old_line >= 1) return { side: 'old', lineNumber: ln.old_line }
  return null
}

export function DiffHunkBlock({
  relPath,
  hunk,
  hunkIndex,
  turnId,
  checkpointAvailable,
  currentSha256,
  isLiveTurnRunning,
  revertingHunkKey,
  pendingAnnotations,
  totalPendingCount,
  onRevertHunk,
  onAddAnnotation,
  hunkAction,
  allowLineComments = true,
}: {
  relPath: string
  hunk: DiffHunk
  hunkIndex: number
  turnId: TurnId | null
  checkpointAvailable: boolean
  currentSha256: Sha256Hex | null
  isLiveTurnRunning: boolean
  revertingHunkKey: string | null
  pendingAnnotations: PendingDiffAnnotation[]
  totalPendingCount: number
  onRevertHunk: (relPath: string, hunkIndex: number, expectedSha256: Sha256Hex) => void
  onAddAnnotation: (ref: DiffAnnotationRef) => { ok: true } | { ok: false; errorKey: string }
  hunkAction?: {
    label: string
    title?: string
    testId?: string
    disabled?: boolean
    loading?: boolean
    onClick: () => void
  }
  allowLineComments?: boolean
}) {
  const { t } = useTranslation()
  const [activeLine, setActiveLine] = useState<ActiveLineTarget | null>(null)
  const [commentText, setCommentText] = useState('')
  const [submitErrorKey, setSubmitErrorKey] = useState<string | null>(null)
  const commentRef = useRef<HTMLTextAreaElement | null>(null)

  const hunkKey = `${relPath}:${hunkIndex}`
  const isThisReverting = revertingHunkKey === hunkKey
  const canRevertHunk =
    Boolean(checkpointAvailable && turnId && currentSha256) && !isLiveTurnRunning && revertingHunkKey === null

  const revertTitle = isLiveTurnRunning
    ? t('diff.revertHunkDisabledRunning')
    : !checkpointAvailable || !turnId
      ? t('diff.revertHunkDisabledNoCheckpoint')
      : !currentSha256
        ? t('diff.revertHunkDisabledNoSha')
        : t('diff.revertHunk')

  const commentBytes = diffCommentUtf8Bytes(normalizeDiffCommentText(commentText))
  const isOverBytes = commentBytes > MAX_DIFF_ANNOTATION_COMMENT_BYTES
  const isAtLimit = totalPendingCount >= MAX_DIFF_ANNOTATIONS_PER_MESSAGE
  const activeErrorMessage = isAtLimit
    ? t('diff.annotationLimitError', { max: MAX_DIFF_ANNOTATIONS_PER_MESSAGE })
    : isOverBytes
      ? t('diff.annotationTooLongError', { maxBytes: MAX_DIFF_ANNOTATION_COMMENT_BYTES })
      : submitErrorKey
        ? t(submitErrorKey, { max: MAX_DIFF_ANNOTATIONS_PER_MESSAGE, maxBytes: MAX_DIFF_ANNOTATION_COMMENT_BYTES })
        : null

  const closeForm = () => {
    setActiveLine(null)
    setCommentText('')
    setSubmitErrorKey(null)
  }

  const handleSubmit = () => {
    if (!activeLine) return
    const result = onAddAnnotation({
      rel_path: relPath,
      hunk_id: hunk.hunk_id,
      side: activeLine.side,
      start_line: activeLine.lineNumber,
      end_line: activeLine.lineNumber,
      comment: commentText,
    })
    if (result.ok) closeForm()
    else setSubmitErrorKey(result.errorKey)
  }

  return (
    <div data-diff-hunk={hunkKey}>
      <div className="flex items-center justify-between gap-2 bg-canvas px-3 py-0.5 text-[11px] text-ink-3">
        <span className="min-w-0 truncate">{hunk.header}</span>
        {hunkAction ? (
          <Button
            size="xs"
            variant="ghost"
            data-hunk-action-btn={hunkAction.testId ?? hunkKey}
            disabled={hunkAction.disabled}
            loading={hunkAction.loading}
            title={hunkAction.title ?? hunkAction.label}
            onClick={hunkAction.onClick}
          >
            {hunkAction.label}
          </Button>
        ) : (
          <Button
            size="xs"
            variant="ghost"
            data-revert-hunk-btn={hunkKey}
            aria-label={t('diff.revertHunkAria', { path: relPath, index: hunkIndex + 1 })}
            disabled={!canRevertHunk}
            loading={isThisReverting}
            title={revertTitle}
            onClick={() => {
              if (currentSha256) onRevertHunk(relPath, hunkIndex, currentSha256)
            }}
          >
            <RotateCcw className="size-3" />
            {t('diff.revertHunk')}
          </Button>
        )}
      </div>

      {hunk.lines.map((ln, idx) => {
        const target = resolveLineTarget(ln)
        const lineKey = target ? `${relPath}:${target.side}:${target.lineNumber}` : null
        const isFormOpen = Boolean(lineKey && activeLine?.lineKey === lineKey)
        const existingOnLine = target
          ? pendingAnnotations.filter(
              (a) => a.ref.rel_path === relPath && a.ref.side === target.side && a.ref.start_line === target.lineNumber,
            )
          : []

        return (
          <div key={`${hunk.hunk_id}-${idx}`}>
            <div
              className={[
                'group/dline flex items-start px-3 whitespace-pre',
                ln.kind === 'added'
                  ? 'bg-green-tint/70 text-green-ink'
                  : ln.kind === 'removed'
                    ? 'bg-red-tint/70 text-red-ink'
                    : 'text-ink-2',
              ].join(' ')}
            >
              <span className="w-8 shrink-0 select-none pr-2 text-right text-ink-3">{ln.old_line ?? ''}</span>
              <span className="w-8 shrink-0 select-none pr-2 text-right text-ink-3">{ln.new_line ?? ''}</span>
              <span className="flex w-5 shrink-0 items-center justify-center select-none">
                {allowLineComments && target && lineKey ? (
                  <button
                    type="button"
                    data-diff-line-comment-btn={lineKey}
                    aria-label={t('diff.addLineCommentAria', { path: relPath, line: target.lineNumber })}
                    title={t('diff.addLineComment')}
                    onClick={() => {
                      if (isFormOpen) {
                        closeForm()
                      } else {
                        setActiveLine({ lineKey, side: target.side, lineNumber: target.lineNumber })
                        setCommentText('')
                        setSubmitErrorKey(null)
                      }
                    }}
                    className={[
                      'hx-focus inline-flex size-4 cursor-pointer items-center justify-center rounded bg-surface text-ink-2 ring-1 ring-line transition-opacity hover:bg-hover hover:text-ink',
                      isFormOpen || existingOnLine.length > 0
                        ? 'opacity-100'
                        : 'opacity-0 group-hover/dline:opacity-100 group-focus-within/dline:opacity-100 focus:opacity-100',
                    ].join(' ')}
                  >
                    <Plus className="size-2.5" />
                  </button>
                ) : null}
              </span>
              <span className="w-4 shrink-0 select-none">
                {ln.kind === 'added' ? '+' : ln.kind === 'removed' ? '-' : ' '}
              </span>
              <span className="min-w-0 flex-1">{ln.text}</span>
              {existingOnLine.length > 0 && (
                <span
                  data-diff-line-comment-count={lineKey ?? undefined}
                  className="ml-2 shrink-0 rounded-full bg-inset px-1.5 font-sans text-[10px] text-ink-2 ring-1 ring-line"
                >
                  {existingOnLine.length}
                </span>
              )}
            </div>

            {isFormOpen && activeLine && (
              <form
                data-slot="diff-inline-comment-form"
                onSubmit={(e) => {
                  e.preventDefault()
                  handleSubmit()
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    e.nativeEvent.stopPropagation?.()
                    e.nativeEvent.stopImmediatePropagation?.()
                    closeForm()
                  }
                }}
                className="mx-3 my-1.5 flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 font-sans text-[12px] text-ink ring-1 ring-line-soft"
              >
                <div className="flex items-center justify-between gap-2 text-[11px] text-ink-3">
                  <span className="truncate font-mono text-ink-2">
                    {relPath}:L{activeLine.lineNumber}
                  </span>
                  <span
                    data-diff-comment-bytes
                    className={
                      isOverBytes
                        ? 'shrink-0 font-mono text-red-ink tabular-nums'
                        : 'shrink-0 font-mono text-ink-3 tabular-nums'
                    }
                  >
                    {commentBytes} / {MAX_DIFF_ANNOTATION_COMMENT_BYTES} B
                  </span>
                </div>

                <div className="relative">
                  <textarea
                    ref={commentRef}
                    data-diff-comment-input
                    rows={2}
                    value={commentText}
                    autoFocus
                    placeholder={t('diff.commentPlaceholder')}
                    aria-label={t('diff.addLineCommentAria', { path: relPath, line: activeLine.lineNumber })}
                    onChange={(e) => {
                      setCommentText(e.target.value)
                      if (submitErrorKey) setSubmitErrorKey(null)
                    }}
                    onKeyDown={(e) => {
                      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
                        e.preventDefault()
                        handleSubmit()
                      }
                    }}
                    className="hx-focus w-full resize-none rounded-[var(--r-xs)] bg-surface px-2 py-1.5 pb-8 text-[12px] text-ink ring-1 ring-line placeholder:text-ink-3"
                  />
                  <VoiceDictationControl
                    id={`diff-annotation-${lineKey}`}
                    variant="compact-inline"
                    value={commentText}
                    onChange={(next) => {
                      setCommentText(next)
                      if (submitErrorKey) setSubmitErrorKey(null)
                    }}
                    inputRef={commentRef}
                  />
                </div>

                {activeErrorMessage && (
                  <p role="alert" data-diff-comment-error className="text-[11px] text-red-ink">
                    {activeErrorMessage}
                  </p>
                )}

                <div className="flex items-center justify-end gap-1.5">
                  <Button type="button" size="xs" variant="ghost" data-diff-comment-cancel onClick={closeForm}>
                    {t('common.cancel')}
                  </Button>
                  <Button
                    type="submit"
                    size="xs"
                    variant="default"
                    data-diff-comment-submit
                    disabled={commentText.trim().length === 0 || isOverBytes || isAtLimit}
                  >
                    {t('diff.addCommentSubmit')}
                  </Button>
                </div>
              </form>
            )}
          </div>
        )
      })}
    </div>
  )
}
