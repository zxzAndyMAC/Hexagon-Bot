// D42-1 + W33A Composer Queue Bar, Honest 4-State Live Steer Controls & Stash Draft Control.
// Follows D37 neutral restraint: zero bright fills, honest `Unknown` notice with 0 auto-retry.
import { useTranslation } from 'react-i18next'
import { ArchiveRestore, Bookmark, CornerDownRight, Pencil, Play, Square, Trash2, X, Zap } from 'lucide-react'
import type { SteerCapability } from '@hexagon/protocol-ts'
import type { QueuePausedReason } from '@/stores/composerQueueSlice'
import type { QueuedComposerMessage, SteerOutcomeRecord } from '@/stores/w3Types'
import { useAppStore } from '@/store'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'

export function ComposerQueueBar({
  items,
  isStreaming,
  steerCapability,
  steerInFlight,
  lastSteerOutcome,
  hasDraft,
  hasStashedDraft,
  pausedReason: pausedReasonProp,
  onEdit,
  onRemove,
  onLiveSteer,
  onInterruptAndRequeue,
  onInterrupt,
  onContinueQueue,
  onDismissSteerOutcome,
  onToggleStash,
}: {
  items: QueuedComposerMessage[]
  isStreaming: boolean
  steerCapability: SteerCapability
  steerInFlight: boolean
  lastSteerOutcome: SteerOutcomeRecord | null
  hasDraft: boolean
  hasStashedDraft: boolean
  pausedReason?: QueuePausedReason | null
  onEdit: (id: string) => void
  onRemove: (id: string) => void
  onLiveSteer: (id: string) => void
  onInterruptAndRequeue: (id: string) => void
  onInterrupt: () => void
  onContinueQueue?: () => void
  onDismissSteerOutcome: () => void
  onToggleStash: () => void
}) {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const storePausedReason = useAppStore((s) => {
    const sid = items[0]?.sessionId ?? activeSessionId
    return sid ? (s.queuePausedReasonBySession[sid] ?? null) : null
  })
  const continueQueuedMessages = useAppStore((s) => s.continueQueuedMessages)
  const pausedReason = pausedReasonProp !== undefined ? pausedReasonProp : storePausedReason
  const handleContinueQueue = () => {
    if (onContinueQueue) {
      onContinueQueue()
      return
    }
    const sid = items[0]?.sessionId ?? activeSessionId
    if (sid) void continueQueuedMessages(sid)
  }
  const showQueue = items.length > 0
  const showStash = hasDraft || hasStashedDraft
  const showOutcome = lastSteerOutcome !== null
  const supportsLiveSteer =
    steerCapability === 'active_tool_boundary' || steerCapability === 'overlapping_prompt'
  const supportsCancelAndRequeue = steerCapability === 'cancel_and_requeue'

  if (!showQueue && !showStash && !showOutcome) return null

  const isPendingSteer =
    lastSteerOutcome?.disposition === 'unknown' && Boolean(lastSteerOutcome.pendingConfirmation)

  const outcomeDotTone =
    lastSteerOutcome?.disposition === 'injected'
      ? 'on'
      : lastSteerOutcome?.disposition === 'unknown'
        ? isPendingSteer
          ? 'info'
          : 'warn'
        : 'neutral'

  const outcomeLabel = lastSteerOutcome
    ? lastSteerOutcome.disposition === 'injected'
      ? t('composerQueue.steerInjectedBadge')
      : lastSteerOutcome.disposition === 'queued_after_active'
        ? t('composerQueue.steerQueuedBadge')
        : lastSteerOutcome.disposition === 'interrupted_for_requeue'
          ? t('composerQueue.steerInterruptedBadge')
          : t('composerQueue.steerUnknownNotice')
    : ''

  return (
    <div
      data-slot="composer-queue-bar"
      className="mx-auto mb-1.5 flex w-full flex-col gap-1.5"
      style={{ maxWidth: 'var(--col-w)' }}
    >
      {showOutcome && lastSteerOutcome && (
        <div
          role="status"
          data-steer-outcome={lastSteerOutcome.disposition}
          data-steer-pending={isPendingSteer ? 'true' : undefined}
          className={
            lastSteerOutcome.disposition === 'unknown' && !isPendingSteer
              ? 'flex items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink ring-1 ring-line-soft'
              : 'flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1 text-[11.5px] text-ink-2 ring-1 ring-line'
          }
        >
          <span className="flex min-w-0 items-center gap-2">
            <Dot tone={outcomeDotTone} pulse={isPendingSteer} />
            <span className="truncate">{outcomeLabel}</span>
          </span>
          <button
            type="button"
            data-dismiss-steer-outcome
            aria-label={t('common.close')}
            title={t('common.close')}
            onClick={onDismissSteerOutcome}
            className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3" />
          </button>
        </div>
      )}

      {showQueue && (
        <div
          data-slot="queued-messages-list"
          className="flex flex-col gap-1 rounded-[var(--r-card)] bg-surface px-2.5 py-2 shadow-[var(--shadow-card)]"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-medium text-ink-3">
            <span className="inline-flex flex-wrap items-center gap-1.5">
              <CornerDownRight className="size-3" />
              {t('composerQueue.heading', { count: items.length })}
              {!isStreaming && (
                <Badge
                  variant={pausedReason === 'previous_turn_failed' ? 'warn' : 'neutral'}
                  data-queue-paused-badge={pausedReason ?? 'paused'}
                >
                  <Dot
                    tone={
                      pausedReason === 'previous_turn_failed'
                        ? 'warn'
                        : pausedReason === 'restored_after_restart'
                          ? 'info'
                          : 'neutral'
                    }
                  />
                  {pausedReason === 'restored_after_restart'
                    ? t('composerQueue.restoredPausedBadge')
                    : pausedReason === 'previous_turn_failed'
                      ? t('composerQueue.failedPausedBadge')
                      : pausedReason === 'user_stopped'
                        ? t('composerQueue.userStoppedPausedBadge')
                        : t('composerQueue.pausedBadge')}
                </Badge>
              )}
            </span>
            {isStreaming ? (
              <Button
                size="xs"
                variant="ghost"
                data-steer-interrupt-btn
                onClick={onInterrupt}
              >
                <Square className="size-2.5 fill-current" />
                {t('composerQueue.interruptTurn')}
              </Button>
            ) : (
              <Button
                size="xs"
                variant="primary"
                disabled={steerInFlight}
                data-queue-continue-btn
                onClick={handleContinueQueue}
              >
                <Play className="size-2.5 fill-current" />
                {t('composerQueue.continueSending')}
              </Button>
            )}
          </div>
          <div className="flex flex-col gap-1">
            {items.map((item, idx) => {
              const isSlash = item.text.trimStart().startsWith('/')
              return (
                <div
                  key={item.id}
                  data-queued-message={item.id}
                  className="hx-enter-subtle group/qrow flex h-[30px] items-center gap-2 rounded-[var(--r-sm)] bg-inset px-2 text-[12px] text-ink"
                >
                  <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">#{idx + 1}</span>
                  <span className="min-w-0 flex-1 truncate">{item.text}</span>
                  <div className="flex shrink-0 items-center gap-1 opacity-85 transition-opacity group-hover/qrow:opacity-100 group-focus-within/qrow:opacity-100">
                    {isStreaming && supportsLiveSteer && (
                      <Button
                        size="xs"
                        variant="default"
                        data-queued-steer={item.id}
                        data-steer-action="live_steer"
                        disabled={steerInFlight || isSlash}
                        title={isSlash ? t('composerQueue.steerSlashForbidden') : t('composerQueue.liveSteer')}
                        onClick={() => onLiveSteer(item.id)}
                      >
                        <Zap className="size-3" />
                        {t('composerQueue.liveSteer')}
                      </Button>
                    )}
                    {isStreaming && supportsCancelAndRequeue && (
                      <Button
                        size="xs"
                        variant="default"
                        data-queued-steer={item.id}
                        data-steer-action="cancel_and_requeue"
                        disabled={steerInFlight}
                        onClick={() => onInterruptAndRequeue(item.id)}
                      >
                        <Zap className="size-3" />
                        {t('composerQueue.interruptAndRequeue')}
                      </Button>
                    )}
                    <button
                      type="button"
                      aria-label={t('composerQueue.editItem')}
                      title={t('composerQueue.editItem')}
                      data-queued-edit={item.id}
                      disabled={steerInFlight}
                      onClick={() => onEdit(item.id)}
                      className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink disabled:cursor-default disabled:opacity-40"
                    >
                      <Pencil className="size-3" />
                    </button>
                    <button
                      type="button"
                      aria-label={t('common.remove')}
                      title={t('common.remove')}
                      data-queued-delete={item.id}
                      disabled={steerInFlight}
                      onClick={() => onRemove(item.id)}
                      className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-red-ink disabled:cursor-default disabled:opacity-40"
                    >
                      <Trash2 className="size-3" />
                    </button>
                  </div>
                </div>
              )
            })}
          </div>
        </div>
      )}

      {showStash && (
        <div className="flex items-center justify-end">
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
