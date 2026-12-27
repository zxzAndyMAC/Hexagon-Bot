// V38-DELTA-UI-EPOCH: Neutral timeline ContextEpochDivider with folding, 6-field capsule drawer, CAS edit & honest Undo.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronUp, FileCode2, GitBranch, MoreHorizontal, Pencil, RotateCcw, ShieldCheck, Sparkles } from 'lucide-react'
import type { Bot, BotId, EpochCapsuleDigest, EpochInheritMode, EpochRotationScope, EpochUndoState, SafeU64, SessionId, UuidV7 } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { selectSessionContextEpochBucket, type ContextEpochPendingTransition } from '@/stores/sessionEpochSlice'
import { BotAvatarWithPresence, type CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'

export interface ContextEpochDividerProps {
  sessionId: SessionId | null; seq: SafeU64; timestampMs: SafeU64; rotationId: string; scope: EpochRotationScope
  inheritMode?: EpochInheritMode; epochNo: number; capsuleId?: string | null; tokensBefore?: SafeU64 | null
  tokensAfter?: SafeU64 | null; measurementSource?: string; undoState?: EpochUndoState; windowTokens?: SafeU64 | null
  isGroupChat: boolean; bots: Bot[]; resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  prevSegmentCount: number; prevRegionId: string; isPrevExpanded: boolean
  onTogglePrevExpanded: () => void; onForkFromPrev?: () => void; onOpenFile?: (path: string) => void
}

const fmtApprox = (n: number): string => (n >= 1_000_000 ? `~${(n / 1_000_000).toFixed(1)}M` : n >= 1_000 ? `~${Math.round(n / 1_000)}k` : `~${n}`)
const fmtTime = (ms: SafeU64): string => { try { return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) } catch { return '' } }
const modeKey = (m: EpochInheritMode): string => (m === 'memory_only' ? 'contextSegment.modeMemory' : m === 'clean_slate' ? 'contextSegment.modeClean' : 'contextSegment.modeHandoff')

export function ContextEpochTransitionRow({ transition, onCancel }: { transition: ContextEpochPendingTransition; onCancel: () => void }) {
  const { t } = useTranslation()
  return (
    <div data-slot="context-epoch-transition" data-transition-kind={transition.kind} className="my-4 flex w-full items-center gap-3">
      <div className="h-px flex-1 bg-line-soft" />
      <div className="flex max-w-[680px] items-center justify-between gap-3 rounded-[var(--r-card)] bg-surface px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line">
        <span className="flex items-center gap-2">
          {transition.kind === 'summarizing' && <span aria-hidden="true" className="inline-block size-3 rounded-full border-2 border-line-strong border-t-ink animate-[hx-spin_.8s_linear_infinite]" />}
          <span>{transition.kind === 'summarizing' ? t('contextSegment.summarizingHint') : t('contextSegment.queuedFailClosedHint')}</span>
        </span>
        <button type="button" data-epoch-transition-cancel onClick={onCancel} className="hx-focus cursor-pointer rounded px-2 py-0.5 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink">
          {transition.kind === 'summarizing' ? t('common.cancel') : t('contextSegment.cancelQueue')}
        </button>
      </div>
      <div className="h-px flex-1 bg-line-soft" />
    </div>
  )
}

export function ContextEpochDivider(props: ContextEpochDividerProps) {
  const { sessionId, seq, timestampMs, rotationId, scope, inheritMode = 'handoff_capsule', epochNo, capsuleId, tokensBefore, tokensAfter, windowTokens, isGroupChat, bots, resolveBotAvatar, prevSegmentCount, prevRegionId, isPrevExpanded, onTogglePrevExpanded, onForkFromPrev, onOpenFile } = props
  const { t } = useTranslation()
  const bucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const fetchEpochCapsule = useAppStore((s) => s.fetchEpochCapsule)
  const updateEpochCapsule = useAppStore((s) => s.updateEpochCapsule)
  const undoEpochRotation = useAppStore((s) => s.undoEpochRotation)

  const [drawerOpen, setDrawerOpen] = useState(false)
  const [editing, setEditing] = useState(false)
  const [overflowOpen, setOverflowOpen] = useState(false)
  const [localUndo, setLocalUndo] = useState<EpochUndoState | null>(null)
  const [draft, setDraft] = useState({ goal: '', plan: '', decisions: '', tests: '', issues: '' })
  const [saving, setSaving] = useState(false)
  const overflowRef = useRef<HTMLDivElement | null>(null)

  const effectiveUndo: EpochUndoState = localUndo ?? props.undoState ?? 'available'
  const capsule = capsuleId ? bucket.capsulesById[capsuleId] ?? null : null

  useEffect(() => {
    if (!overflowOpen) return
    const onDown = (e: MouseEvent) => { if (!overflowRef.current?.contains(e.target as Node)) setOverflowOpen(false) }
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setOverflowOpen(false) }
    document.addEventListener('mousedown', onDown); window.addEventListener('keydown', onKey)
    return () => { document.removeEventListener('mousedown', onDown); window.removeEventListener('keydown', onKey) }
  }, [overflowOpen])

  if (effectiveUndo === 'reverted') {
    return (
      <div data-entry-seq={seq} data-entry-kind="context_epoch_divider" data-divider-reverted="true" className="my-3 flex w-full items-center gap-3 text-[11px] text-ink-3">
        <div className="h-px flex-1 bg-line-soft" />
        <span>{t('contextSegment.revertedDivider', { time: fmtTime(timestampMs) })}</span>
        <div className="h-px flex-1 bg-line-soft" />
      </div>
    )
  }

  const scopedBotIds: BotId[] = scope.kind === 'single_bot' ? [scope.bot_id] : scope.kind === 'selected_bots' ? scope.bot_ids : []
  const scopedBots = scopedBotIds.map((id) => bots.find((b) => b.bot_id === id)).filter((b): b is Bot => Boolean(b))
  const isMemberScoped = isGroupChat && scopedBotIds.length > 0
  const titleText = isMemberScoped
    ? t('contextSegment.dividerMembersRotated', { members: scopedBots.map((b) => b.display_name).join('、') || scopedBotIds.join('、') })
    : scope.kind === 'whole_room' && isGroupChat ? t('contextSegment.dividerWholeGroup', { n: epochNo }) : t('contextSegment.dividerTitle', { n: epochNo })

  const hasTelemetry = tokensBefore != null && tokensAfter != null && tokensBefore > 0
  const hasRealWindow = windowTokens != null && windowTokens > 0
  const savedDelta = hasTelemetry ? fmtApprox(Math.max(0, tokensBefore - tokensAfter)) : ''
  // V43-TRACK-C (INV-V43-14): Never fabricate a 200k denominator when windowTokens is unknown;
  // clearly distinguish conversation-context delta from total-window occupancy.
  const savingsText = !hasTelemetry
    ? t('contextSegment.freshWindowHonest')
    : hasRealWindow
      ? t('contextSegment.savedTokensBadge', {
          before: Math.min(100, Math.round((tokensBefore / windowTokens) * 100)),
          after: Math.min(100, Math.round((tokensAfter / windowTokens) * 100)),
          tokens: savedDelta,
        })
      : t('contextSegment.savedTokensDeltaOnly', { tokens: savedDelta })

  const openCapsuleDrawer = async () => {
    const next = !drawerOpen; setDrawerOpen(next); setEditing(false)
    if (next && sessionId && capsuleId && !capsule) await fetchEpochCapsule(sessionId, capsuleId as UuidV7)
  }
  const startEdit = () => {
    const d = capsule?.digest
    setDraft({ goal: d?.goal ?? '', plan: d?.approved_plan_ref ?? '', decisions: (d?.architecture_decisions ?? []).join('\n'), tests: (d?.verified_tests ?? []).join('\n'), issues: (d?.open_issues ?? []).join('\n') })
    setEditing(true)
  }
  const saveEdit = async () => {
    if (!sessionId || !capsule) return
    setSaving(true)
    const digest: EpochCapsuleDigest = {
      goal: draft.goal.trim(), approved_plan_ref: draft.plan.trim(),
      architecture_decisions: draft.decisions.split('\n').map((l) => l.trim()).filter(Boolean),
      touched_files: capsule.digest?.touched_files ?? [],
      verified_tests: draft.tests.split('\n').map((l) => l.trim()).filter(Boolean),
      open_issues: draft.issues.split('\n').map((l) => l.trim()).filter(Boolean),
      receipts: capsule.digest?.receipts,
    }
    const res = await updateEpochCapsule(sessionId, capsule.capsule_id, capsule.revision ?? 1, digest)
    setSaving(false); if (res) setEditing(false)
  }
  const handleUndo = async () => {
    if (!sessionId) return
    const res = await undoEpochRotation(sessionId, rotationId as UuidV7)
    if (res.unavailableHasNewMessages) { setLocalUndo('unavailable_has_new_messages'); setOverflowOpen(true) }
  }
  const genSourceKey = capsule?.generation_source === 'semantic_ai' ? 'contextSegment.sourceSemantic' : capsule?.generation_source === 'offline_deterministic' ? 'contextSegment.sourceOffline' : 'contextSegment.sourceSpeculative'

  return (
    <div data-entry-seq={seq} data-entry-kind="context_epoch_divider" data-rotation-id={rotationId} className="my-4 flex w-full items-center gap-3">
      <div className="h-px flex-1 bg-line-soft" />
      <div className="w-full max-w-[680px] rounded-[var(--r-card)] bg-surface px-3 py-2 ring-1 ring-line">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            {isMemberScoped ? (
              <div className="flex shrink-0 items-center -space-x-1.5" data-divider-avatar-stack>
                {scopedBots.slice(0, 3).map((b) => (
                  <div key={b.bot_id} className="size-[18px] overflow-hidden rounded-full ring-1 ring-surface">
                    <BotAvatarWithPresence id={b.bot_id} name={b.display_name} colorToken={b.color_token} customAvatar={resolveBotAvatar(b.bot_id, b.avatar?.hash)} status="idle" variant="list" />
                  </div>
                ))}
                {scopedBots.length > 3 && <span className="inline-flex h-[18px] items-center rounded-full bg-inset px-1 text-[10px] font-medium text-ink-2 ring-1 ring-line-soft">+{scopedBots.length - 3}</span>}
              </div>
            ) : <Sparkles className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />}
            <span className="min-w-0 truncate text-[12.5px] font-medium text-ink">{titleText}</span>
            <span className="shrink-0 rounded bg-inset px-1.5 py-0.5 text-[11px] text-ink-2">{t(modeKey(inheritMode))}</span>
          </div>
          <span
            data-divider-savings-badge
            title={
              hasTelemetry && hasRealWindow
                ? t('contextSegment.conversationContextTooltip', { window: fmtApprox(windowTokens) })
                : t('contextSegment.conversationContextLabel')
            }
            className="shrink-0 rounded-full bg-inset px-2 py-0.5 font-mono text-[11px] text-ink-2 tabular-nums ring-1 ring-line-soft"
          >
            {savingsText}
          </span>
        </div>

        <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
          {prevSegmentCount > 0 && (
            <button type="button" data-divider-fold-btn aria-expanded={isPrevExpanded} aria-controls={isPrevExpanded && prevRegionId ? prevRegionId : undefined} onClick={onTogglePrevExpanded} className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 text-[12px] text-ink-2 transition-colors hover:bg-hover hover:text-ink">
              {isPrevExpanded ? <ChevronUp className="size-3" /> : <ChevronDown className="size-3" />}
              <span>{isPrevExpanded ? t('contextSegment.collapsePrev') : t('contextSegment.expandPrev', { count: prevSegmentCount })}</span>
            </button>
          )}
          {inheritMode === 'handoff_capsule' && capsuleId && (
            <button type="button" data-divider-capsule-btn aria-expanded={drawerOpen} onClick={() => void openCapsuleDrawer()} className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 text-[12px] text-ink-2 transition-colors hover:bg-hover hover:text-ink">
              <span>{t('contextSegment.viewSummary')}</span>
            </button>
          )}
          {effectiveUndo === 'available' ? (
            <button type="button" data-divider-undo-btn disabled={bucket.busy} onClick={() => void handleUndo()} className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 text-[12px] text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-45">
              <RotateCcw className="size-3" /><span>{t('contextSegment.undoRotate')}</span>
            </button>
          ) : (
            <div ref={overflowRef} className="relative ml-auto">
              <button type="button" data-divider-overflow-btn aria-haspopup="menu" aria-expanded={overflowOpen} aria-label={t('contextSegment.restoreOptionsAria')} onClick={() => setOverflowOpen((v) => !v)} className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded px-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink">
                <MoreHorizontal className="size-3.5" />
              </button>
              {overflowOpen && (
                <div role="menu" data-slot="divider-restore-menu" className="absolute right-0 top-full z-30 mt-1 w-56 rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line">
                  <p className="px-2 py-1 text-[11px] text-ink-3">{t('contextSegment.undoUnavailableHint')}</p>
                  {onForkFromPrev && (
                    <button type="button" role="menuitem" data-divider-fork-prev-btn onClick={() => { setOverflowOpen(false); onForkFromPrev() }} className="flex w-full cursor-pointer items-center gap-1.5 rounded-[6px] px-2 py-1.5 text-left text-[12px] text-ink hover:bg-hover">
                      <GitBranch className="size-3.5 shrink-0 text-ink-3" /><span className="truncate">{t('contextSegment.forkFromPrevious')}</span>
                    </button>
                  )}
                  {inheritMode === 'handoff_capsule' && capsuleId && (
                    <button type="button" role="menuitem" onClick={() => { setOverflowOpen(false); void openCapsuleDrawer() }} className="flex w-full cursor-pointer items-center gap-1.5 rounded-[6px] px-2 py-1.5 text-left text-[12px] text-ink hover:bg-hover">
                      <span className="truncate">{t('contextSegment.viewSummary')}</span>
                    </button>
                  )}
                </div>
              )}
            </div>
          )}
        </div>

        {drawerOpen && (
          <div data-slot="context-epoch-capsule-drawer" className="mt-2 max-h-[260px] overflow-y-auto border-t border-line-soft pt-2 text-[12px]">
            <div className="mb-2 flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-[11px] text-ink-3">
                <span>{t(genSourceKey)}</span>
                <span title={t('contextSegment.redactedTooltip')} className="inline-flex items-center text-ink-3"><ShieldCheck className="size-3" aria-hidden="true" /></span>
              </div>
              {capsule && !editing && (
                <button type="button" data-capsule-edit-btn onClick={startEdit} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11.5px] text-ink-2 hover:bg-hover hover:text-ink">
                  <Pencil className="size-3" /><span>{t('common.edit')}</span>
                </button>
              )}
            </div>
            {capsule?.focus_hint && <div className="mb-2 rounded bg-inset px-2 py-1 text-[12px] text-ink"><span className="font-medium">{t('contextSegment.focusHintPrefix')}</span> {capsule.focus_hint}</div>}
            {editing ? (
              <div className="flex min-h-[180px] flex-col gap-2" onKeyDown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); setEditing(false) } }}>
                <input data-capsule-goal-input aria-label={t('contextSegment.capsuleGoal')} value={draft.goal} onChange={(e) => setDraft((d) => ({ ...d, goal: e.target.value }))} className="rounded bg-inset px-2 py-1 text-[12px] text-ink ring-1 ring-line outline-none focus:ring-[var(--accent)]" />
                <input data-capsule-plan-input aria-label={t('contextSegment.capsulePlan')} value={draft.plan} onChange={(e) => setDraft((d) => ({ ...d, plan: e.target.value }))} className="rounded bg-inset px-2 py-1 text-[12px] text-ink ring-1 ring-line outline-none focus:ring-[var(--accent)]" />
                <textarea rows={2} data-capsule-decisions-input aria-label={t('contextSegment.capsuleDecisions')} value={draft.decisions} onChange={(e) => setDraft((d) => ({ ...d, decisions: e.target.value }))} className="rounded bg-inset px-2 py-1 text-[12px] text-ink ring-1 ring-line outline-none focus:ring-[var(--accent)]" />
                <div className="grid grid-cols-2 gap-2">
                  <textarea rows={2} aria-label={t('contextSegment.capsuleTests')} value={draft.tests} onChange={(e) => setDraft((d) => ({ ...d, tests: e.target.value }))} className="rounded bg-inset px-2 py-1 text-[12px] text-ink ring-1 ring-line outline-none" />
                  <textarea rows={2} aria-label={t('contextSegment.capsuleIssues')} value={draft.issues} onChange={(e) => setDraft((d) => ({ ...d, issues: e.target.value }))} className="rounded bg-inset px-2 py-1 text-[12px] text-ink ring-1 ring-line outline-none" />
                </div>
                <div className="flex justify-end gap-1.5">
                  <Button size="xs" variant="ghost" data-capsule-cancel-btn onClick={() => setEditing(false)}>{t('common.cancel')}</Button>
                  <Button size="xs" variant="ink" loading={saving} data-capsule-save-btn onClick={() => void saveEdit()}>{t('contextSegment.saveSummaryBtn')}</Button>
                </div>
              </div>
            ) : capsule?.digest ? (
              <div className="flex min-h-[120px] flex-col gap-1.5 text-ink-2">
                {capsule.digest.goal && <div><span className="font-medium text-ink">{t('contextSegment.capsuleGoal')}: </span>{capsule.digest.goal}</div>}
                {capsule.digest.approved_plan_ref && <div><span className="font-medium text-ink">{t('contextSegment.capsulePlan')}: </span>{capsule.digest.approved_plan_ref}</div>}
                {capsule.digest.architecture_decisions && capsule.digest.architecture_decisions.length > 0 && <div><span className="font-medium text-ink">{t('contextSegment.capsuleDecisions')}: </span>{capsule.digest.architecture_decisions.join(' · ')}</div>}
                {capsule.digest.touched_files && capsule.digest.touched_files.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    <span className="font-medium text-ink">{t('contextSegment.capsuleFiles')}:</span>
                    {capsule.digest.touched_files.map((fp) => (
                      <button key={fp} type="button" data-capsule-file-chip={fp} onClick={() => onOpenFile?.(fp)} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded bg-inset px-1.5 py-0.5 font-mono text-[11px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink">
                        <FileCode2 className="size-3 shrink-0 text-ink-3" /><span>{fp}</span>
                      </button>
                    ))}
                  </div>
                )}
                {capsule.digest.verified_tests && capsule.digest.verified_tests.length > 0 && <div><span className="font-medium text-ink">{t('contextSegment.capsuleTests')}: </span>{capsule.digest.verified_tests.join(' · ')}</div>}
                {capsule.digest.open_issues && capsule.digest.open_issues.length > 0 && <div><span className="font-medium text-ink">{t('contextSegment.capsuleIssues')}: </span>{capsule.digest.open_issues.join(' · ')}</div>}
              </div>
            ) : <div className="py-2 text-ink-3">{t('common.loading')}</div>}
          </div>
        )}
      </div>
      <div className="h-px flex-1 bg-line-soft" />
    </div>
  )
}
