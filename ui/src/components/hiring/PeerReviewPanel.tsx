// Wave 3.5 Peer Review 400px Overlay Drawer (<= 260L).
// Escape closes ONLY PeerReviewPanel, never HiringDrawer.
// Renders 1..=3 veteran bots' structured verdicts (`recommend_hire` / `observe_with_caution` / `recommend_reject`)
// with 1-click "Insert follow-up" into the interview composer.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, MessageSquarePlus, Users, X } from 'lucide-react'
import {
  MAX_HIRING_PEER_REVIEWERS,
  type Bot,
  type BotId,
  type Group,
  type GroupId,
  type HiringPeerReviewEntry,
} from '@hexagon/protocol-ts'
import { Button } from '@/components/ui/button'
import { StyledSelect } from '@/components/ui/native-select'
import { Spinner } from '@/components/ui/spinner'

export interface PeerReviewPanelProps {
  open: boolean
  groups: Group[]
  bots: Bot[]
  defaultGroupId: GroupId | null
  reviews: HiringPeerReviewEntry[]
  loading: boolean
  onClose: () => void
  onRequestReview: (reviewerBotIds: BotId[]) => void
  onInsertFollowUp: (question: string) => void
}

function verdictDotClass(verdict: HiringPeerReviewEntry['verdict']): string {
  if (verdict === 'recommend_hire') return 'bg-green'
  if (verdict === 'observe_with_caution') return 'bg-orange'
  return 'bg-red'
}

export function PeerReviewPanel({
  open,
  groups,
  bots,
  defaultGroupId,
  reviews,
  loading,
  onClose,
  onRequestReview,
  onInsertFollowUp,
}: PeerReviewPanelProps) {
  const { t } = useTranslation()
  const panelRef = useRef<HTMLDivElement | null>(null)
  const [selectedGroupId, setSelectedGroupId] = useState<string>(
    defaultGroupId ?? groups[0]?.group_id ?? '',
  )
  const [prevOpen, setPrevOpen] = useState(open)

  if (open && !prevOpen) {
    setPrevOpen(true)
    if (defaultGroupId) setSelectedGroupId(defaultGroupId)
  } else if (!open && prevOpen) {
    setPrevOpen(false)
  }

  const effectiveGroupId = groups.some((g) => g.group_id === selectedGroupId)
    ? selectedGroupId
    : (defaultGroupId ?? groups[0]?.group_id ?? '')

  const eligibleBots = useMemo(() => {
    const grp = groups.find((g) => g.group_id === effectiveGroupId)
    if (!grp) return []
    return grp.member_bot_ids
      .map((id) => bots.find((b) => b.bot_id === id))
      .filter((b): b is Bot => Boolean(b))
  }, [groups, bots, effectiveGroupId])

  const [selectedIds, setSelectedIds] = useState<BotId[]>(() =>
    eligibleBots.slice(0, 2).map((b) => b.bot_id),
  )

  const activeSelectedIds = useMemo(() => {
    const valid = selectedIds.filter((id) => eligibleBots.some((b) => b.bot_id === id))
    if (valid.length > 0) return valid.slice(0, MAX_HIRING_PEER_REVIEWERS)
    return eligibleBots.slice(0, 2).map((b) => b.bot_id)
  }, [selectedIds, eligibleBots])

  // Escape isolation: closes ONLY PeerReviewPanel
  useEffect(() => {
    if (!open) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [open, onClose])

  if (!open) return null

  const toggleReviewer = (botId: BotId) => {
    setSelectedIds((prev) => {
      const base = prev.length > 0 ? prev : activeSelectedIds
      if (base.includes(botId)) return base.filter((id) => id !== botId)
      if (base.length >= MAX_HIRING_PEER_REVIEWERS) return [...base.slice(1), botId]
      return [...base, botId]
    })
  }

  return (
    <aside
      ref={panelRef}
      role="dialog"
      aria-label={t('hiring.peerReviewTitle')}
      data-slot="hiring-peer-review-panel"
      className="hx-reveal absolute inset-y-0 right-0 z-30 flex w-[min(400px,100%)] flex-col border-l border-line bg-surface shadow-[var(--shadow-overlay)]"
    >
      <header className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-line-soft px-3.5">
        <div className="flex min-w-0 items-center gap-2">
          <Users className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <h2 className="truncate text-[13px] font-semibold text-ink">{t('hiring.peerReviewTitle')}</h2>
        </div>
        <button
          type="button"
          data-peer-review-close
          aria-label={t('common.close')}
          onClick={onClose}
          className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
        >
          <X className="size-3.5" />
        </button>
      </header>

      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3.5">
        {groups.length > 0 && (
          <div className="flex flex-col gap-1">
            <span className="text-[11.5px] font-medium text-ink-2">{t('hiring.peerReviewGroupLabel')}</span>
            <StyledSelect
              size="sm"
              aria-label={t('hiring.peerReviewGroupLabel')}
              data-peer-review-group-select
              value={effectiveGroupId}
              options={groups.map((g) => ({ value: g.group_id, label: g.display_name }))}
              onValueChange={(v) => setSelectedGroupId(v)}
            />
          </div>
        )}

        {eligibleBots.length === 0 ? (
          <div
            data-peer-review-empty
            className="rounded-[var(--r-card)] bg-inset p-3 text-[12px] text-ink-3 ring-1 ring-line-soft"
          >
            {t('hiring.peerReviewNoVeterans')}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            <div className="flex items-center justify-between text-[11.5px] text-ink-2">
              <span>{t('hiring.peerReviewSelectLabel', { max: MAX_HIRING_PEER_REVIEWERS })}</span>
              <span className="font-mono tabular-nums text-ink-3">
                {activeSelectedIds.length}/{MAX_HIRING_PEER_REVIEWERS}
              </span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {eligibleBots.map((bot) => {
                const picked = activeSelectedIds.includes(bot.bot_id)
                return (
                  <button
                    key={bot.bot_id}
                    type="button"
                    data-peer-reviewer-chip={bot.bot_id}
                    aria-pressed={picked}
                    onClick={() => toggleReviewer(bot.bot_id)}
                    className={[
                      'hx-focus inline-flex h-7 cursor-pointer items-center gap-1 rounded-[var(--r-sm)] px-2 text-[12px] transition-colors',
                      picked
                        ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
                        : 'bg-inset text-ink-2 ring-1 ring-line-soft hover:bg-hover',
                    ].join(' ')}
                  >
                    {picked && <Check className="size-3" />}
                    <span className="max-w-[140px] truncate">{bot.display_name}</span>
                  </button>
                )
              })}
            </div>
            <Button
              size="sm"
              variant="ink"
              disabled={loading || activeSelectedIds.length === 0}
              data-peer-review-submit
              onClick={() => onRequestReview(activeSelectedIds)}
            >
              {loading && <Spinner size={12} />}
              <span>{t('hiring.peerReviewRunBtn')}</span>
            </Button>
          </div>
        )}

        <div className="flex flex-col gap-2.5 pt-1" data-slot="peer-review-verdicts">
          {reviews.map((rev) => (
            <article
              key={rev.reviewer_bot_id}
              data-peer-verdict-card={rev.reviewer_bot_id}
              className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line-soft"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="truncate text-[12.5px] font-semibold text-ink">{rev.reviewer_name}</span>
                <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium text-ink-2 ring-1 ring-line-soft">
                  <span className={`size-1.5 rounded-full ${verdictDotClass(rev.verdict)}`} aria-hidden="true" />
                  <span>{t(`hiring.verdict.${rev.verdict}`)}</span>
                </span>
              </div>
              <p className="text-[12px] leading-relaxed text-ink-2">{rev.summary}</p>
              {(rev.risk_points ?? []).length > 0 && (
                <ul className="list-disc space-y-0.5 pl-4 text-[11.5px] text-ink-3">
                  {(rev.risk_points ?? []).map((pt, i) => (
                    <li key={i}>{pt}</li>
                  ))}
                </ul>
              )}
              {(rev.follow_up_questions ?? []).length > 0 && (
                <div className="flex flex-col gap-1 border-t border-line-soft/70 pt-2">
                  {(rev.follow_up_questions ?? []).map((q, i) => (
                    <button
                      key={i}
                      type="button"
                      data-peer-followup-btn={rev.reviewer_bot_id}
                      onClick={() => onInsertFollowUp(q)}
                      className="hx-focus flex cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] bg-surface px-2 py-1.5 text-left text-[11.5px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink"
                    >
                      <MessageSquarePlus className="size-3.5 shrink-0 text-accent-ink" />
                      <span className="min-w-0 flex-1 truncate">{q}</span>
                    </button>
                  ))}
                </div>
              )}
            </article>
          ))}
        </div>
      </div>
    </aside>
  )
}
