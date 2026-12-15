// W33A Inline @diff-comment Chips rendered above ChatComposer textarea (D37 neutral surface, <= 150L).
import { useTranslation } from 'react-i18next'
import { MessageSquareCode, X } from 'lucide-react'
import type { PendingDiffAnnotation } from '@/stores/w3Types'

export function DiffAnnotationChips({
  items,
  onRemove,
}: {
  items: PendingDiffAnnotation[]
  onRemove: (id: string) => void
}) {
  const { t } = useTranslation()
  if (items.length === 0) return null

  return (
    <div data-slot="diff-annotation-chips" className="flex flex-wrap gap-1.5">
      {items.map((item) => {
        const lineLabel =
          item.ref.end_line > item.ref.start_line
            ? `L${item.ref.start_line}-${item.ref.end_line}`
            : `L${item.ref.start_line}`
        return (
          <div
            key={item.id}
            data-diff-annotation-chip={item.id}
            className="inline-flex max-w-full items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[11.5px] text-ink ring-1 ring-line"
          >
            <MessageSquareCode className="size-3 shrink-0 text-ink-3" />
            <span className="shrink-0 font-mono text-[11px] text-ink-2">
              {item.ref.rel_path}:{lineLabel}
            </span>
            <span className="min-w-0 max-w-[220px] truncate text-ink">{item.ref.comment}</span>
            <button
              type="button"
              data-remove-diff-annotation={item.id}
              aria-label={t('diff.removeAnnotationAria', {
                path: item.ref.rel_path,
                line: item.ref.start_line,
              })}
              title={t('common.remove')}
              onClick={() => onRemove(item.id)}
              className="hx-focus inline-flex size-4 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
            >
              <X className="size-3" />
            </button>
          </div>
        )
      })}
    </div>
  )
}
