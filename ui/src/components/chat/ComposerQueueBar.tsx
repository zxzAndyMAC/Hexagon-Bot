// D42-1 + §2.4 Composer Queue Bar & Stash Draft Control (pure neutral surface, 30px rows, hover-revealed actions).
// Supports Edit, Delete, and 1-click "Interrupt & Steer" while streaming, plus Stash/Restore Draft.
import { useTranslation } from 'react-i18next'
import { ArchiveRestore, Bookmark, CornerDownRight, Pencil, Trash2, Zap } from 'lucide-react'
import type { QueuedComposerMessage } from '@/store'
import { Button } from '@/components/ui/button'

export function ComposerQueueBar({
  items,
  isStreaming,
  hasDraft,
  hasStashedDraft,
  onEdit,
  onRemove,
  onInterruptAndSteer,
  onToggleStash,
}: {
  items: QueuedComposerMessage[]
  isStreaming: boolean
  hasDraft: boolean
  hasStashedDraft: boolean
  onEdit: (id: string) => void
  onRemove: (id: string) => void
  onInterruptAndSteer: (id: string) => void
  onToggleStash: () => void
}) {
  const { t } = useTranslation()
  const showQueue = items.length > 0
  const showStash = hasDraft || hasStashedDraft

  if (!showQueue && !showStash) return null

  return (
    <div
      data-slot="composer-queue-bar"
      className="mx-auto mb-1.5 flex w-full flex-col gap-1.5"
      style={{ maxWidth: 'var(--col-w)' }}
    >
      {showQueue && (
        <div
          data-slot="queued-messages-list"
          className="flex flex-col gap-1 rounded-[var(--r-card)] bg-surface px-2.5 py-2 shadow-[var(--shadow-card)]"
        >
          <div className="flex items-center justify-between text-[11px] font-medium text-ink-3">
            <span className="inline-flex items-center gap-1.5">
              <CornerDownRight className="size-3" />
              {t('composerQueue.heading', { count: items.length })}
            </span>
          </div>
          <div className="flex flex-col gap-1">
            {items.map((item, idx) => (
              <div
                key={item.id}
                data-queued-message={item.id}
                className="hx-enter-subtle group/qrow flex h-[30px] items-center gap-2 rounded-[var(--r-sm)] bg-inset px-2 text-[12px] text-ink"
              >
                <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">#{idx + 1}</span>
                <span className="min-w-0 flex-1 truncate">{item.text}</span>
                <div className="flex shrink-0 items-center gap-1 opacity-85 transition-opacity group-hover/qrow:opacity-100 group-focus-within/qrow:opacity-100">
                  {isStreaming && (
                    <Button
                      size="xs"
                      variant="default"
                      data-queued-steer={item.id}
                      onClick={() => onInterruptAndSteer(item.id)}
                    >
                      <Zap className="size-3" />
                      {t('composerQueue.interruptSteer')}
                    </Button>
                  )}
                  <button
                    type="button"
                    aria-label={t('composerQueue.editItem')}
                    title={t('composerQueue.editItem')}
                    data-queued-edit={item.id}
                    onClick={() => onEdit(item.id)}
                    className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
                  >
                    <Pencil className="size-3" />
                  </button>
                  <button
                    type="button"
                    aria-label={t('common.remove')}
                    title={t('common.remove')}
                    data-queued-delete={item.id}
                    onClick={() => onRemove(item.id)}
                    className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-red-ink"
                  >
                    <Trash2 className="size-3" />
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {showStash && (
        <div className="flex justify-end">
          <button
            type="button"
            data-composer-stash-btn
            onClick={onToggleStash}
            className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-full bg-surface px-2.5 py-1 text-[11px] text-ink-2 shadow-[var(--shadow-card)] transition-colors hover:bg-hover hover:text-ink"
          >
            {hasDraft ? <Bookmark className="size-3" /> : <ArchiveRestore className="size-3" />}
            <span>
              {hasDraft
                ? hasStashedDraft
                  ? t('composerQueue.swapStashDraft')
                  : t('composerQueue.stashDraft')
                : t('composerQueue.restoreDraft')}
            </span>
          </button>
        </div>
      )}
    </div>
  )
}
