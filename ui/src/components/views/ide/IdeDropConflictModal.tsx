// Compact D37 Modals for:
// 1. Two-Stage Finder Drag-In Conflict Resolution (`INV-V38-DROP-02`, KeepBoth / Overwrite+CAS / Skip + Apply-to-remaining).
// 2. Native Two-Step System Trash Confirmation (`INV-V38-TREE-01`, recoverable notice + honest descendant count).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Copy, FileWarning, RefreshCw, SkipForward, Trash2 } from 'lucide-react'
import type {
  CommitDroppedImportDecision,
  CommitDroppedImportRequest,
  DropConflictResolution,
  StageDroppedImportResult,
  TrashInspectResult,
} from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'

export interface IdeDropConflictModalProps {
  staged: StageDroppedImportResult | null
  committing?: boolean
  onCommit: (req: CommitDroppedImportRequest) => void
  onCancel: () => void
}

export function IdeDropConflictModal({
  staged,
  committing = false,
  onCommit,
  onCancel,
}: IdeDropConflictModalProps) {
  const { t } = useTranslation()
  const conflicts = staged?.conflicts ?? []
  const [cursor, setCursor] = useState(0)
  const [applyToRemaining, setApplyToRemaining] = useState(false)
  const [decisions, setDecisions] = useState<CommitDroppedImportDecision[]>([])
  const [trackedBatchId, setTrackedBatchId] = useState<string | null>(staged?.batch_id ?? null)
  const dialogRef = useRef<HTMLDivElement | null>(null)

  const nextBatchId = staged?.batch_id ?? null
  if (nextBatchId !== trackedBatchId) {
    setTrackedBatchId(nextBatchId)
    setCursor(0)
    setApplyToRemaining(false)
    setDecisions([])
  }

  const isOpen = Boolean(staged && conflicts.length > 0)
  useEffect(() => {
    if (!isOpen) return
    requestAnimationFrame(() => dialogRef.current?.focus())
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onCancel()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [isOpen, onCancel])

  if (!staged || conflicts.length === 0) return null

  const current = conflicts[Math.min(cursor, conflicts.length - 1)]
  const remainingAfterCurrent = Math.max(0, conflicts.length - cursor - 1)

  const handleChoose = (resolution: DropConflictResolution) => {
    if (committing) return
    // INV-V38-DROP-02: When applyToRemaining is checked, emit compact default_action +
    // ONLY prior sparse overrides (never expand remaining conflicts) to stay strictly <= 52 KiB.
    if (applyToRemaining) {
      onCommit({
        batch_id: staged.batch_id,
        session_id: staged.session_id,
        scope_id: staged.scope_id,
        default_action: resolution,
        overrides: decisions,
      })
      return
    }

    const nextDecision: CommitDroppedImportDecision = {
      rel_path: current.rel_path,
      resolution,
      ...(resolution === 'overwrite' ? { expected_sha256: current.expected_sha256 } : {}),
    }

    if (remainingAfterCurrent === 0) {
      onCommit({
        batch_id: staged.batch_id,
        session_id: staged.session_id,
        scope_id: staged.scope_id,
        default_action: null,
        overrides: [...decisions, nextDecision],
      })
      return
    }

    setDecisions((prev) => [...prev, nextDecision])
    setCursor((i) => i + 1)
  }

  return (
    <div
      ref={dialogRef}
      tabIndex={-1}
      role="dialog"
      aria-modal="true"
      aria-label={t('ide.dropConflictTitle')}
      data-slot="ide-drop-conflict-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-4 outline-none"
    >
      <div className="flex w-full max-w-[400px] flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line-strong">
        <div className="flex items-start gap-2.5">
          <span className="mt-0.5 grid size-8 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-ink-2 ring-1 ring-line-soft">
            <FileWarning className="size-4" aria-hidden="true" />
          </span>
          <div className="min-w-0 flex-1">
            <h3 className="text-[13.5px] font-semibold text-ink">{t('ide.dropConflictTitle')}</h3>
            <p className="mt-1 break-all font-mono text-[11.5px] text-ink-2" data-ide-drop-conflict-path>
              {current.rel_path}
            </p>
            <p className="mt-1 text-[11.5px] text-ink-3">
              {t('ide.dropConflictProgress', { current: cursor + 1, total: conflicts.length })}
            </p>
          </div>
        </div>

        {remainingAfterCurrent > 0 && (
          <label className="flex cursor-pointer items-center gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[12px] text-ink-2 ring-1 ring-line-soft">
            <input
              type="checkbox"
              data-ide-drop-apply-all
              checked={applyToRemaining}
              onChange={(e) => setApplyToRemaining(e.target.checked)}
              className="accent-[var(--accent)]"
            />
            <span>{t('ide.dropApplyToRemaining', { count: remainingAfterCurrent })}</span>
          </label>
        )}

        <div className="flex flex-col gap-1.5">
          <Button
            size="sm"
            variant="primary"
            disabled={committing}
            data-ide-drop-choice="keep_both"
            onClick={() => handleChoose('keep_both')}
            className="justify-start"
          >
            <Copy className="size-3.5 shrink-0" />
            <span>{t('ide.dropChoiceKeepBoth')}</span>
          </Button>
          <Button
            size="sm"
            variant="default"
            disabled={committing}
            data-ide-drop-choice="overwrite"
            onClick={() => handleChoose('overwrite')}
            className="justify-start"
          >
            <RefreshCw className="size-3.5 shrink-0" />
            <span>{t('ide.dropChoiceOverwrite')}</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            disabled={committing}
            data-ide-drop-choice="skip"
            onClick={() => handleChoose('skip')}
            className="justify-start"
          >
            <SkipForward className="size-3.5 shrink-0" />
            <span>{t('ide.dropChoiceSkip')}</span>
          </Button>
        </div>

        <div className="flex justify-end border-t border-line-soft pt-2">
          <Button size="xs" variant="ghost" disabled={committing} data-ide-drop-cancel onClick={onCancel}>
            {t('common.cancel')}
          </Button>
        </div>
      </div>
    </div>
  )
}

export interface IdeTrashConfirmModalProps {
  info: TrashInspectResult | null
  trashing?: boolean
  onConfirm: () => void
  onCancel: () => void
}

export function IdeTrashConfirmModal({
  info,
  trashing = false,
  onConfirm,
  onCancel,
}: IdeTrashConfirmModalProps) {
  const { t } = useTranslation()
  const dialogRef = useRef<HTMLDivElement | null>(null)
  const isOpen = Boolean(info)

  useEffect(() => {
    if (!isOpen) return
    requestAnimationFrame(() => dialogRef.current?.focus())
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onCancel()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [isOpen, onCancel])

  if (!info) return null

  const descendantCount = info.descendant_count ?? 0
  const descendantNote =
    info.is_dir && !info.is_symlink && descendantCount > 0
      ? info.count_capped
        ? t('ide.trashDescendantsCapped', { count: descendantCount })
        : t('ide.trashDescendants', { count: descendantCount })
      : info.is_symlink
        ? t('ide.trashSymlinkHint')
        : null

  return (
    <div
      ref={dialogRef}
      tabIndex={-1}
      role="dialog"
      aria-modal="true"
      aria-label={t('ide.trashConfirmTitle')}
      data-slot="ide-trash-confirm-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-4 outline-none"
    >
      <div className="flex w-full max-w-[380px] flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line-strong">
        <div className="flex items-start gap-2.5">
          <span className="mt-0.5 grid size-8 shrink-0 place-items-center rounded-[var(--r-sm)] bg-inset text-red-ink ring-1 ring-line-soft">
            <Trash2 className="size-4" aria-hidden="true" />
          </span>
          <div className="min-w-0 flex-1">
            <h3 className="text-[13.5px] font-semibold text-ink">{t('ide.trashConfirmTitle')}</h3>
            <p className="mt-1 break-all font-mono text-[11.5px] text-ink-2" data-ide-trash-path>
              {info.rel_path}
            </p>
            <p className="mt-1 text-[12px] text-ink-3">{t('ide.trashRecoverableHint')}</p>
            {descendantNote && (
              <p className="mt-1 text-[11.5px] font-medium text-ink-2" data-ide-trash-descendants>
                {descendantNote}
              </p>
            )}
          </div>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-line-soft pt-2.5">
          <Button size="xs" variant="ghost" disabled={trashing} data-ide-trash-cancel onClick={onCancel}>
            {t('common.cancel')}
          </Button>
          <Button
            size="xs"
            variant="danger"
            loading={trashing}
            data-ide-trash-confirm
            onClick={onConfirm}
          >
            <Trash2 className="size-3" />
            <span>{t('ide.ctxMoveToTrash')}</span>
          </Button>
        </div>
      </div>
    </div>
  )
}
