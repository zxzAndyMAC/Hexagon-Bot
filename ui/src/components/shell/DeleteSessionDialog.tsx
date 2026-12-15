// Wave 3.2B-1 Permanent Delete Session Confirmation AlertDialog (<= 75 lines, D37 neutral + red danger CTA).
// Explicitly warns that history & search index are permanently removed while spend/usage ledger remains preserved.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Trash2 } from 'lucide-react'
import type { SessionSummary } from '@hexagon/protocol-ts'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogIcon,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'

export function DeleteSessionDialog({
  session,
  onClose,
  onConfirmDelete,
}: {
  session: SessionSummary | null
  onClose: () => void
  onConfirmDelete: (sessionId: string) => Promise<boolean>
}) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)

  const handleConfirm = async () => {
    if (!session) return
    setBusy(true)
    try {
      const ok = await onConfirmDelete(session.session_id)
      if (ok) onClose()
    } finally {
      setBusy(false)
    }
  }

  return (
    <AlertDialog open={Boolean(session)} onOpenChange={(open) => { if (!open && !busy) onClose() }}>
      <AlertDialogContent busy={busy} data-slot="delete-session-dialog" className="w-[min(440px,calc(100vw-32px))]">
        <AlertDialogHeader>
          <AlertDialogIcon tone="err">
            <Trash2 className="size-4" />
          </AlertDialogIcon>
          <div className="min-w-0 flex-1">
            <AlertDialogTitle>{t('sessions.deleteDialogTitle')}</AlertDialogTitle>
            <AlertDialogDescription className="mt-1">
              {t('sessions.deleteDialogDesc', { title: session?.title ?? '' })}
            </AlertDialogDescription>
          </div>
        </AlertDialogHeader>
        <div
          data-slot="delete-session-ledger-note"
          className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
        >
          {t('sessions.deleteDialogLedgerNote')}
        </div>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={onClose}>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction
            variant="danger"
            loading={busy}
            data-confirm-delete-session-btn
            onClick={() => void handleConfirm()}
          >
            {t('sessions.deletePermanently')}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
