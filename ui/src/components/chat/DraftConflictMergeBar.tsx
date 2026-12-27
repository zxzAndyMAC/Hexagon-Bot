// ADE-CORE-P2 Wave P2-C: Multi-Window Draft CAS Conflict Merge Bar.
// Offers 3 lossless merge options (Keep local / Use latest / Concatenate both)
// with revision metadata so concurrent multi-window edits never silently drop user text.
import { useTranslation } from 'react-i18next'
import { AlertTriangle, Check, GitMerge, RotateCcw } from 'lucide-react'
import type { SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'

export function DraftConflictMergeBar({ sessionId }: { sessionId: SessionId | null }) {
  const { t } = useTranslation()
  const conflict = useAppStore((s) =>
    sessionId ? (s.draftConflictBySession[sessionId] ?? null) : null,
  )
  const resolveDraftConflict = useAppStore((s) => s.resolveDraftConflict)

  if (!sessionId || !conflict) return null

  const previewText = (conflict.server_text ?? '').slice(0, 120)

  return (
    <div
      role="alert"
      data-slot="draft-conflict-merge-bar"
      data-conflict-revision={conflict.server_revision ?? 0}
      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-orange-tint p-2.5 text-[12px] shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium text-orange-ink">
          <AlertTriangle className="size-3.5 shrink-0" />
          <span>{t('p2c.draftConflictTitle')}</span>
        </div>
        <Badge variant="warn" className="font-mono tabular-nums">
          {t('p2c.draftConflictRevision', { rev: conflict.server_revision ?? 0 })}
        </Badge>
      </div>

      {previewText && (
        <p className="truncate rounded-[var(--r-xs)] bg-surface px-2 py-1 font-mono text-[11.5px] text-ink-2">
          {previewText}
        </p>
      )}

      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="xs"
          variant="default"
          data-draft-conflict-keep-local
          onClick={() => void resolveDraftConflict(sessionId, 'keep_local')}
        >
          <Check className="size-3" />
          {t('p2c.draftConflictKeepLocal')}
        </Button>
        <Button
          size="xs"
          variant="default"
          data-draft-conflict-use-latest
          onClick={() => void resolveDraftConflict(sessionId, 'use_latest')}
        >
          <RotateCcw className="size-3" />
          {t('p2c.draftConflictUseLatest')}
        </Button>
        <Button
          size="xs"
          variant="primary"
          data-draft-conflict-concat-both
          onClick={() => void resolveDraftConflict(sessionId, 'concat_both')}
        >
          <GitMerge className="size-3" />
          {t('p2c.draftConflictConcatBoth')}
        </Button>
      </div>
    </div>
  )
}
