// Wave 3 + W33A Turn Diff, Single-Hunk CAS Revert & Inline @diff-comment Workbench Pane.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ExternalLink, RefreshCw, RotateCcw } from 'lucide-react'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'
import { Empty } from '@/components/ui/empty'
import { DiffHunkBlock } from './DiffHunkBlock'

const EMPTY_ANNOTATIONS: never[] = []

export function DiffWorkbenchPane() {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)
  const turnDiffBySession = useAppStore((s) => s.turnDiffBySession)
  const isLiveTurnRunning = useAppStore((s) =>
    s.activeSessionId ? Boolean(s.liveTurns[s.activeSessionId]) : false,
  )
  const activeHeadSeq = useAppStore((s) =>
    s.activeSessionId ? (s.snapshots[s.activeSessionId]?.head_seq ?? null) : null,
  )
  const revertingHunkKey = useAppStore((s) =>
    s.activeSessionId ? s.revertingHunkBySession[s.activeSessionId] ?? null : null,
  )
  const pendingAnnotations = useAppStore((s) =>
    s.activeSessionId ? s.pendingDiffAnnotationsBySession[s.activeSessionId] ?? EMPTY_ANNOTATIONS : EMPTY_ANNOTATIONS,
  )
  const loadTurnDiff = useAppStore((s) => s.loadTurnDiff)
  const revertTurnCheckpoint = useAppStore((s) => s.revertTurnCheckpoint)
  const revertTurnHunk = useAppStore((s) => s.revertTurnHunk)
  const addDiffAnnotation = useAppStore((s) => s.addDiffAnnotation)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)

  const diff = activeSessionId ? turnDiffBySession[activeSessionId] : null
  const [revertConfirmOpen, setRevertConfirmOpen] = useState(false)
  const [revertingCheckpoint, setRevertingCheckpoint] = useState(false)
  const cancelRevertRef = useRef<HTMLButtonElement | null>(null)
  const workspace = activeSessionId
    ? snapshots[activeSessionId]?.summary.workspace ?? { kind: 'unbound' as const }
    : { kind: 'unbound' as const }
  const scopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null

  useEffect(() => {
    if (!revertConfirmOpen) return
    cancelRevertRef.current?.focus()
  }, [revertConfirmOpen])

  const lastLoadTriggerRef = useRef<{
    sessionId: string | null
    wasRunning: boolean
    headSeq: number | null
  }>({ sessionId: null, wasRunning: false, headSeq: null })

  useEffect(() => {
    if (!activeSessionId) {
      lastLoadTriggerRef.current = { sessionId: null, wasRunning: false, headSeq: null }
      return
    }
    const prev = lastLoadTriggerRef.current
    const sessionChanged = prev.sessionId !== activeSessionId
    const turnFinished = !sessionChanged && prev.wasRunning && !isLiveTurnRunning
    const headSeqChanged = !sessionChanged && prev.headSeq !== activeHeadSeq
    lastLoadTriggerRef.current = {
      sessionId: activeSessionId,
      wasRunning: isLiveTurnRunning,
      headSeq: activeHeadSeq,
    }
    if (sessionChanged || turnFinished || headSeqChanged) {
      void loadTurnDiff(activeSessionId, undefined, { silent: true })
    }
  }, [activeSessionId, isLiveTurnRunning, activeHeadSeq, loadTurnDiff])

  if (!activeSessionId) {
    return (
      <div className="flex h-full items-center justify-center p-6">
        <Empty icon="diff" title={t('diff.emptyTitle')} desc={t('diff.emptyDesc')} />
      </div>
    )
  }

  return (
    <div data-slot="diff-workbench-pane" className="flex h-full min-h-0 flex-col bg-page text-ink">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-line-soft bg-surface px-3">
        <div className="flex items-center gap-2 text-[12px]">
          <span className="font-semibold text-ink">{t('diff.title')}</span>
          {diff && (
            <span className="font-mono text-[11px] tabular-nums">
              <span className="text-green-ink">+{diff.total_added_lines}</span>{' '}
              <span className="text-red-ink">-{diff.total_removed_lines}</span>
            </span>
          )}
        </div>
        <div className="flex items-center gap-1.5">
          {diff?.checkpoint_available && diff.turn_id && (
            <Button
              size="xs"
              variant="ghost"
              className="text-red-ink"
              data-revert-turn-checkpoint-btn
              loading={revertingCheckpoint}
              disabled={isLiveTurnRunning || revertingHunkKey !== null || revertingCheckpoint}
              onClick={() => setRevertConfirmOpen(true)}
            >
              <RotateCcw className="size-3" />
              {t('diff.revertCheckpoint')}
            </Button>
          )}
          <Button size="xs" variant="ghost" onClick={() => void loadTurnDiff(activeSessionId, null)}>
            <RefreshCw className="size-3" />
          </Button>
        </div>
      </div>

      {revertConfirmOpen && diff?.checkpoint_available && diff.turn_id && (
        <div
          role="alertdialog"
          aria-modal="false"
          aria-label={t('diff.revertTurnConfirmTitle')}
          data-slot="revert-turn-confirm-dialog"
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              setRevertConfirmOpen(false)
            }
          }}
          className="flex flex-wrap items-center justify-between gap-2 border-b border-line bg-inset px-3 py-2 text-[12px]"
        >
          <div className="min-w-0 flex-1">
            <div className="font-medium text-ink">{t('diff.revertTurnConfirmTitle')}</div>
            <div className="text-[11.5px] text-ink-2">{t('diff.revertTurnConfirmDesc')}</div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              ref={cancelRevertRef}
              size="xs"
              variant="ghost"
              data-revert-turn-cancel-btn
              onClick={() => setRevertConfirmOpen(false)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="danger"
              loading={revertingCheckpoint}
              disabled={revertingCheckpoint}
              data-revert-turn-confirm-btn
              onClick={async () => {
                setRevertConfirmOpen(false)
                setRevertingCheckpoint(true)
                try {
                  await revertTurnCheckpoint(activeSessionId, diff.turn_id!)
                } finally {
                  setRevertingCheckpoint(false)
                }
              }}
            >
              {t('diff.revertTurnConfirmAction')}
            </Button>
          </div>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {!diff || diff.files.length === 0 ? (
          <Empty icon="diff" title={t('diff.emptyTitle')} desc={t('diff.emptyDesc')} />
        ) : (
          <div className="flex flex-col gap-3">
            {diff.files.map((file) => (
              <div key={file.relative_path} className="overflow-hidden rounded-[var(--r-card)] bg-surface ring-1 ring-line">
                <div className="flex items-center justify-between border-b border-line-soft bg-inset px-3 py-1.5 text-[12px]">
                  <span className="truncate font-mono text-ink">{file.relative_path}</span>
                  <div className="flex shrink-0 items-center gap-2">
                    <span className="font-mono text-[11px] tabular-nums">
                      <span className="text-green-ink">+{file.added_lines}</span>{' '}
                      <span className="text-red-ink">-{file.removed_lines}</span>
                    </span>
                    {scopeId && (
                      <button
                        type="button"
                        onClick={() => void openWorkspaceFile(activeSessionId, scopeId, file.relative_path)}
                        className="inline-flex cursor-pointer items-center gap-1 text-[11px] text-accent-ink hover:underline"
                      >
                        <ExternalLink className="size-3" />
                        {t('diff.openInIde')}
                      </button>
                    )}
                  </div>
                </div>
                <div className="overflow-x-auto font-mono text-[11.5px] leading-[1.55]">
                  {file.hunks.map((hunk, hunkIdx) => (
                    <DiffHunkBlock
                      key={`${activeSessionId}:${diff.turn_id ?? 'latest'}:${file.relative_path}:${hunk.hunk_id}`}
                      relPath={file.relative_path}
                      hunk={hunk}
                      hunkIndex={hunkIdx}
                      turnId={diff.turn_id ?? null}
                      checkpointAvailable={diff.checkpoint_available}
                      currentSha256={file.current_sha256 ?? null}
                      isLiveTurnRunning={isLiveTurnRunning}
                      revertingHunkKey={revertingHunkKey}
                      pendingAnnotations={pendingAnnotations}
                      totalPendingCount={pendingAnnotations.length}
                      onRevertHunk={(relPath, idx, sha) => {
                        if (diff.turn_id) {
                          void revertTurnHunk(activeSessionId, diff.turn_id, relPath, idx, sha)
                        }
                      }}
                      onAddAnnotation={(ref) => addDiffAnnotation(activeSessionId, ref)}
                    />
                  ))}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
