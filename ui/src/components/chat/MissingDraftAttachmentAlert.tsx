// Wave 3.3B Campaign 2D: Transparent missing draft attachment alert bar (D37 neutral surface, <= 150L).
// Explicitly exposes disk-missing persisted draft attachments with Re-attach and Remove actions;
// NEVER silently drops items or blocks typing/sending other valid content.
import { useTranslation } from 'react-i18next'
import type { RichComposerAttachment } from '@/lib/attachments'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'

export interface MissingDraftAttachmentAlertProps {
  attachments: RichComposerAttachment[]
  onRemove: (id: string) => void
  onReattach?: (att: RichComposerAttachment) => void
}

export function MissingDraftAttachmentAlert({
  attachments,
  onRemove,
  onReattach,
}: MissingDraftAttachmentAlertProps) {
  const { t } = useTranslation()
  if (attachments.length === 0) return null

  return (
    <div
      role="status"
      data-slot="missing-draft-attachments"
      className="hx-enter-subtle flex flex-col gap-1.5 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
    >
      {attachments.map((att) => (
        <div
          key={att.id}
          data-missing-attachment-item={att.id}
          className="flex flex-wrap items-center justify-between gap-2"
        >
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <Icon name="warn" size={13} className="shrink-0 text-orange-ink" />
            <span className="truncate font-mono text-[11.5px] font-medium text-ink">
              {att.fileName || att.label}
            </span>
            <span className="truncate text-ink-2">
              {t('composerDraft.missingOnDiskHint')}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            {onReattach && (
              <Button
                size="xs"
                variant="ghost"
                data-missing-attachment-reattach={att.id}
                onClick={() => onReattach(att)}
              >
                {t('composerDraft.reattachBtn')}
              </Button>
            )}
            <Button
              size="xs"
              variant="ghost"
              data-missing-attachment-remove={att.id}
              onClick={() => onRemove(att.id)}
            >
              {t('common.remove')}
            </Button>
          </div>
        </div>
      ))}
    </div>
  )
}
