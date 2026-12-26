// P1-5 Fail-Closed GroupTask Close-Guard Dialog.
// Displays ALL 7 `GroupTaskCloseBlockReason` variants with counts/sources and enforces
// human-only force-close requiring a non-empty audited `force_reason` (<= 512 bytes).
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, ShieldAlert } from 'lucide-react'
import {
  MAX_GROUP_TASK_FORCE_REASON_BYTES,
  type CloseActor,
  type GroupTask,
  type GroupTaskCloseBlockReason,
} from '@hexagon/protocol-ts'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogError,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import { Field, Textarea } from '@/components/ui/input'

export interface GroupTaskCloseGuardDialogProps {
  open: boolean
  task: GroupTask | null
  targetStatus: 'done' | 'cancelled'
  reasons: readonly GroupTaskCloseBlockReason[]
  actor?: CloseActor
  busy?: boolean
  errorMessage?: string | null
  onForceClose: (forceReason: string, actor: CloseActor) => Promise<unknown> | void
  onDismiss: () => void
}

function renderReasonText(
  reason: GroupTaskCloseBlockReason,
  t: (k: string, opts?: Record<string, unknown>) => string,
): { title: string; badge: string; failClosed: boolean } {
  switch (reason.kind) {
    case 'active_child_turns':
      return {
        title: t('groupTaskCloseGuard.reasons.activeChildTurns', { count: reason.count }),
        badge: String(reason.count),
        failClosed: false,
      }
    case 'unresolved_needs_you':
      return {
        title: t('groupTaskCloseGuard.reasons.unresolvedNeedsYou', { count: reason.count }),
        badge: String(reason.count),
        failClosed: false,
      }
    case 'unresolved_ask_wizards':
      return {
        title: t('groupTaskCloseGuard.reasons.unresolvedAskWizards', { count: reason.count }),
        badge: String(reason.count),
        failClosed: false,
      }
    case 'unresolved_failed_branches':
      return {
        title: t('groupTaskCloseGuard.reasons.unresolvedFailedBranches', { count: reason.count }),
        badge: String(reason.count),
        failClosed: false,
      }
    case 'blocking_open_prs':
      return {
        title: t('groupTaskCloseGuard.reasons.blockingOpenPrs', { count: reason.count }),
        badge: String(reason.count),
        failClosed: false,
      }
    case 'last_linked_turn_not_completed':
      return {
        title: t('groupTaskCloseGuard.reasons.lastLinkedTurnNotCompleted'),
        badge: t('groupTaskCloseGuard.reasons.incompleteBadge'),
        failClosed: false,
      }
    case 'dependency_query_failed':
      return {
        title: t('groupTaskCloseGuard.reasons.dependencyQueryFailed', { source: reason.source }),
        badge: t('groupTaskCloseGuard.reasons.failClosedBadge'),
        failClosed: true,
      }
  }
}

export function GroupTaskCloseGuardDialog({
  open,
  task,
  targetStatus,
  reasons,
  actor = 'human',
  busy = false,
  errorMessage = null,
  onForceClose,
  onDismiss,
}: GroupTaskCloseGuardDialogProps) {
  const { t } = useTranslation()
  const sessionKey = `${open ? 'open' : 'closed'}:${task?.task_id ?? ''}:${targetStatus}`
  const [draft, setDraft] = useState<{ key: string; text: string }>({ key: sessionKey, text: '' })
  const [localErrorState, setLocalErrorState] = useState<{ key: string; message: string | null }>({
    key: sessionKey,
    message: null,
  })

  const forceReason = draft.key === sessionKey ? draft.text : ''
  const localError = localErrorState.key === sessionKey ? localErrorState.message : null

  const trimmedReason = forceReason.trim()
  const reasonUtf8Bytes = new TextEncoder().encode(trimmedReason).length
  const reasonTooLong = reasonUtf8Bytes > MAX_GROUP_TASK_FORCE_REASON_BYTES
  const isHuman = actor === 'human'
  const canForceClose = isHuman && trimmedReason.length > 0 && !reasonTooLong && !busy

  const handleOpenChange = (nextOpen: boolean) => {
    if (!nextOpen && !busy) {
      setDraft({ key: '', text: '' })
      setLocalErrorState({ key: '', message: null })
      onDismiss()
    }
  }

  const handleSubmit = async () => {
    if (!isHuman) {
      setLocalErrorState({ key: sessionKey, message: t('groupTaskCloseGuard.humanOnlyError') })
      return
    }
    if (!trimmedReason) {
      setLocalErrorState({ key: sessionKey, message: t('groupTaskCloseGuard.reasonRequired') })
      return
    }
    if (reasonTooLong) {
      setLocalErrorState({
        key: sessionKey,
        message: t('groupTaskCloseGuard.reasonTooLong', {
          bytes: reasonUtf8Bytes,
          max: MAX_GROUP_TASK_FORCE_REASON_BYTES,
        }),
      })
      return
    }
    setLocalErrorState({ key: sessionKey, message: null })
    await onForceClose(trimmedReason, actor)
  }

  const activeError =
    localError ||
    (reasonTooLong
      ? t('groupTaskCloseGuard.reasonTooLong', {
          bytes: reasonUtf8Bytes,
          max: MAX_GROUP_TASK_FORCE_REASON_BYTES,
        })
      : null) ||
    errorMessage

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        busy={busy}
        aria-modal="true"
        data-slot="group-task-close-guard-dialog"
        className="max-w-[520px]"
      >
        <DialogHeader>
          <DialogIcon tone="warn">
            <ShieldAlert className="size-4" />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('groupTaskCloseGuard.title')}</DialogTitle>
            {task && (
              <DialogDescription className="truncate">
                {t('groupTaskCloseGuard.subtitle', {
                  title: task.title,
                  status: t(`group.taskStatus.${targetStatus}`),
                })}
              </DialogDescription>
            )}
          </div>
        </DialogHeader>

        <div className="flex flex-col gap-2" data-slot="close-guard-reasons">
          <div className="text-[12px] font-medium text-ink">
            {t('groupTaskCloseGuard.blockersHeading', { count: reasons.length })}
          </div>
          <ul className="flex flex-col gap-1.5">
            {reasons.map((reason, idx) => {
              const rendered = renderReasonText(reason, t)
              return (
                <li
                  key={`${reason.kind}-${idx}`}
                  data-close-block-reason={reason.kind}
                  data-fail-closed={rendered.failClosed ? 'true' : undefined}
                  className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <AlertTriangle
                      className={[
                        'size-3.5 shrink-0',
                        rendered.failClosed ? 'text-red-ink' : 'text-orange-ink',
                      ].join(' ')}
                      aria-hidden="true"
                    />
                    <span className="min-w-0 break-words">{rendered.title}</span>
                  </div>
                  <Badge variant={rendered.failClosed ? 'neutral' : 'line'} className="shrink-0 font-mono tabular-nums">
                    {rendered.badge}
                  </Badge>
                </li>
              )
            })}
          </ul>
        </div>

        <div className="flex flex-col gap-1.5">
          <p className="text-[11.5px] text-ink-3" data-close-guard-human-only-note>
            {t('groupTaskCloseGuard.humanOnlyNote')}
          </p>
          <Field label={t('groupTaskCloseGuard.reasonLabel')}>
            <Textarea
              rows={3}
              disabled={!isHuman || busy}
              value={forceReason}
              onChange={(e) => {
                setDraft({ key: sessionKey, text: e.target.value })
                if (localError) setLocalErrorState({ key: sessionKey, message: null })
              }}
              placeholder={t('groupTaskCloseGuard.reasonPlaceholder')}
              aria-label={t('groupTaskCloseGuard.reasonLabel')}
              data-close-guard-reason-input
              className="text-[12.5px]"
            />
          </Field>
        </div>

        {activeError && <DialogError data-close-guard-error>{activeError}</DialogError>}

        <DialogFooter>
          <Button
            size="xs"
            variant="ghost"
            disabled={busy}
            data-close-guard-cancel
            onClick={() => handleOpenChange(false)}
          >
            {t('common.cancel')}
          </Button>
          <Button
            size="xs"
            variant="danger"
            loading={busy}
            disabled={!canForceClose}
            data-close-guard-force-submit
            onClick={() => void handleSubmit()}
          >
            {t('groupTaskCloseGuard.forceCloseBtn')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
