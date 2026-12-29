// D38 + §3.1 3-Tier Composer Attachment Tray + Chunk Upload Progress / Rejection / Cancel:
// - Uploading batch card: bottom 2px bg-ink/70 or hx-skl shimmer bar + persistent × cancel (`hex_cancel_media_batch`)
// - Validation rejection cards: left 2px --red stripe + 1-line human reason + remove button (NO blocking modal)
// - Images: 48x48px ObjectURL thumbnails with click Lightbox modal (conditionally mounted)
// - Documents / Code: FileTypeIcon + human size; clickable to open 200KB preview in Right IDE
// - Folders: neutral capsule with file count + size + truncation indicator
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Folder, X } from 'lucide-react'
import type { RichComposerAttachment } from '@/lib/attachments'
import type { RejectedAttachmentNotice } from '@/stores/w3Types'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { MissingDraftAttachmentAlert } from './MissingDraftAttachmentAlert'

export function ComposerAttachmentTray({
  attachments,
  activeMediaBatchId = null,
  rejectedNotices = [],
  onRemove,
  onReattachMissing,
  onPreviewText,
  onCancelMediaBatch,
  onDismissRejection,
}: {
  attachments: RichComposerAttachment[]
  activeMediaBatchId?: string | null
  rejectedNotices?: RejectedAttachmentNotice[]
  onRemove: (id: string) => void
  onReattachMissing?: (att: RichComposerAttachment) => void
  onPreviewText: (virtualPath: string, content: string) => void
  onCancelMediaBatch?: () => void
  onDismissRejection?: (id: string) => void
}) {
  const { t } = useTranslation()
  const [lightboxImg, setLightboxImg] = useState<RichComposerAttachment | null>(null)
  const missingAttachments = attachments.filter((a) => Boolean(a.missingOnDisk))
  const presentAttachments = attachments.filter((a) => !a.missingOnDisk)

  if (attachments.length === 0 && !activeMediaBatchId && rejectedNotices.length === 0) return null

  return (
    <>
      <div data-slot="rich-attachment-tray" className="flex flex-col gap-1.5">
        {/* §3.1 Uploading Media Batch Card with bottom 2px progress/shimmer bar + persistent × cancel */}
        {activeMediaBatchId && (
          <div
            data-slot="media-batch-bar"
            data-media-batch-id={activeMediaBatchId}
            className="hx-enter-subtle relative overflow-hidden rounded-[8px] bg-inset px-2.5 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex min-w-0 items-center gap-2">
                <span
                  aria-hidden="true"
                  className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
                />
                <span className="truncate">{t('attachments.stagingInProgress')}</span>
              </span>
              {onCancelMediaBatch && (
                <button
                  type="button"
                  data-media-batch-cancel
                  aria-label={t('common.cancel')}
                  title={t('common.cancel')}
                  onClick={onCancelMediaBatch}
                  className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
                >
                  <X className="size-3" />
                </button>
              )}
            </div>
            <div
              aria-hidden="true"
              className="absolute right-0 bottom-0 left-0 h-[2px] overflow-hidden bg-line"
            >
              <span className="block h-full w-full animate-hx-skl bg-gradient-to-r from-transparent via-ink/70 to-transparent motion-reduce:hidden" />
            </div>
          </div>
        )}

        {/* §3.1 Inline Validation Rejection Notices (left 2px --red stripe + 1-line human reason + remove) */}
        {rejectedNotices.length > 0 && (
          <div className="flex flex-col gap-1" data-slot="attachment-rejections">
            {rejectedNotices.map((rej) => (
              <div
                key={rej.id}
                role="status"
                data-attachment-rejection={rej.code}
                className="hx-enter-subtle flex items-center justify-between gap-2 rounded-[8px] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
              >
                <span className="min-w-0 flex-1 truncate">{rej.message}</span>
                {onDismissRejection && (
                  <button
                    type="button"
                    aria-label={t('common.remove')}
                    data-dismiss-rejection={rej.id}
                    onClick={() => onDismissRejection(rej.id)}
                    className="hx-focus shrink-0 cursor-pointer rounded px-1.5 py-0.5 text-[11px] text-ink-3 hover:bg-hover hover:text-ink"
                  >
                    {t('common.remove')}
                  </button>
                )}
              </div>
            ))}
          </div>
        )}

        {missingAttachments.length > 0 && (
          <MissingDraftAttachmentAlert
            attachments={missingAttachments}
            onRemove={onRemove}
            onReattach={onReattachMissing}
          />
        )}

        {presentAttachments.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5">
            {presentAttachments.map((att) => {
              if (att.kind === 'image' && att.previewDataUrl) {
                return (
                  <div
                    key={att.id}
                    data-rich-attachment={att.id}
                    data-attachment-kind="image"
                    className="group relative size-12 shrink-0 overflow-hidden rounded-[8px] bg-inset ring-1 ring-line"
                  >
                    <button
                      type="button"
                      onClick={() => setLightboxImg(att)}
                      title={`${att.label} (${att.detail})`}
                      className="size-full cursor-pointer"
                    >
                      <img src={att.previewDataUrl} alt={att.label} className="size-full object-cover" />
                    </button>
                    <button
                      type="button"
                      aria-label={t('common.remove')}
                      onClick={() => onRemove(att.id)}
                      className="absolute top-0.5 right-0.5 grid size-4 cursor-pointer place-items-center rounded-full bg-ink/80 text-page opacity-0 transition-opacity group-hover:opacity-100 focus-visible:opacity-100"
                    >
                      <X className="size-2.5" />
                    </button>
                  </div>
                )
              }

              if (att.kind === 'folder') {
                return (
                  <div
                    key={att.id}
                    data-rich-attachment={att.id}
                    data-attachment-kind="folder"
                    tabIndex={0}
                    onKeyDown={(e) => {
                      if (e.key === 'Backspace' || e.key === 'Delete') {
                        e.preventDefault()
                        onRemove(att.id)
                      }
                    }}
                    className="hx-focus inline-flex h-8 max-w-[260px] items-center gap-1.5 rounded-[8px] bg-inset px-2 text-[11.5px] text-ink ring-1 ring-line"
                  >
                    <Folder className="size-3.5 shrink-0 text-ink-3" />
                    <span className="truncate font-medium">{att.label}/</span>
                    <span className="shrink-0 font-mono text-[10.5px] text-ink-3">{att.detail}</span>
                    <button
                      type="button"
                      aria-label={t('common.remove')}
                      onClick={() => onRemove(att.id)}
                      className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
                    >
                      <X className="size-3" />
                    </button>
                  </div>
                )
              }

              return (
                <div
                  key={att.id}
                  data-rich-attachment={att.id}
                  data-attachment-kind="file"
                  tabIndex={0}
                  onKeyDown={(e) => {
                    if (e.key === 'Backspace' || e.key === 'Delete') {
                      e.preventDefault()
                      onRemove(att.id)
                    }
                  }}
                  className="hx-focus inline-flex h-8 max-w-[240px] items-center gap-1.5 rounded-[8px] bg-inset px-2 text-[11.5px] text-ink ring-1 ring-line"
                >
                  <button
                    type="button"
                    onClick={() => {
                      if (att.isTextPreviewable) {
                        onPreviewText(att.virtualPath ?? `attached/${att.fileName}`, att.content)
                      }
                    }}
                    title={att.isTextPreviewable ? t('attachments.clickPreviewIde') : att.label}
                    className="flex min-w-0 cursor-pointer items-center gap-1.5"
                  >
                    <FileTypeIcon name={att.fileName} kind="file" size={14} />
                    <span className="truncate font-medium">{att.label}</span>
                    <span className="shrink-0 font-mono text-[10.5px] text-ink-3">{att.detail}</span>
                  </button>
                  <button
                    type="button"
                    aria-label={t('common.remove')}
                    onClick={() => onRemove(att.id)}
                    className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
                  >
                    <X className="size-3" />
                  </button>
                </div>
              )
            })}
          </div>
        )}
      </div>

      {/* Conditional Image Lightbox Modal */}
      {lightboxImg && lightboxImg.previewDataUrl && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={lightboxImg.label}
          data-slot="image-lightbox-modal"
          onClick={() => setLightboxImg(null)}
          className="fixed inset-0 z-[100] flex items-center justify-center bg-scrim p-6"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="relative max-h-[88vh] max-w-[88vw] overflow-hidden rounded-[var(--r-panel)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-2 flex items-center justify-between gap-4 text-[12px]">
              <span className="truncate font-medium text-ink">
                {lightboxImg.label} · <span className="font-mono text-ink-3">{lightboxImg.detail}</span>
              </span>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => setLightboxImg(null)}
                className="cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-4" />
              </button>
            </div>
            <img
              src={lightboxImg.previewDataUrl}
              alt={lightboxImg.label}
              className="max-h-[78vh] max-w-[82vw] rounded-[var(--r-sm)] object-contain"
            />
          </div>
        </div>
      )}
    </>
  )
}
