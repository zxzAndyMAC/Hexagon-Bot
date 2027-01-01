// Unified Needs You Inbox View (D28 / D37 / Wave 3 authoritative daemon entries ONLY).
// Strictly renders daemon-issued NeedsYouEntry records; NEVER fabricates entries client-side.
// Routes `requires_host_approval_receipt === true` through `hex_native_command({ frame })`
// with `host_approval_receipt_id: null`, `ConfirmRecovery.new_command_id: null`, and exact note preservation.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AskWizardView, NeedsYouDecision, NeedsYouEntry, ToolApprovalResolution } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import {
  cleanAffectedTargetSummary,
  isLiveRecoverySummary,
  localizeDaemonPromptText,
  localizeRecoverySummary,
  localizeToolActionName,
  localizeToolReceiptSummary,
  parseOptionRecommendedLabel,
} from '@/lib/formatProtocolError'
import { AskQuestionWizardCard, QuestionBubbleCard } from '@/components/chat/AskQuestionWizardCard'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card } from '@/components/ui/card'
import { Textarea } from '@/components/ui/input'
import { Empty } from '@/components/ui/empty'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

function NeedsYouNoteField({
  itemId,
  value,
  placeholder,
  onChange,
}: {
  itemId: string
  value: string
  placeholder: string
  onChange: (next: string) => void
}) {
  const ref = useRef<HTMLTextAreaElement | null>(null)
  return (
    <div className="relative">
      <Textarea
        ref={ref}
        rows={2}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        aria-label={placeholder}
        className="min-h-[54px] pb-8 text-[12px]"
      />
      <VoiceDictationControl
        id={`needs-you-note-${itemId}`}
        variant="compact-inline"
        value={value}
        onChange={onChange}
        inputRef={ref}
      />
    </div>
  )
}

export function NeedsYouView() {
  const { t } = useTranslation()
  const entries = useAppStore((s) => s.needsYouEntries)
  const resolvingId = useAppStore((s) => s.resolvingNeedsYouId)
  const resolvingToolApprovalId = useAppStore((s) => s.resolvingToolApprovalId)
  const resolveNeedsYou = useAppStore((s) => s.resolveNeedsYou)
  const resolveToolApproval = useAppStore((s) => s.resolveToolApproval)
  const refreshNeedsYou = useAppStore((s) => s.refreshNeedsYou)
  const refreshRecoveryCheckpoints = useAppStore((s) => s.refreshRecoveryCheckpoints)
  const refreshSessionSnapshot = useAppStore((s) => s.refreshSessionSnapshot)
  const clearSessionInlineError = useAppStore((s) => s.clearSessionInlineError)
  const bots = useAppStore((s) => s.bots)
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const snapshots = useAppStore((s) => s.snapshots)
  const highlightedNeedsYouId = useAppStore((s) => s.highlightedNeedsYouId)
  const selectSession = useAppStore((s) => s.selectSession)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const questionBubblesById = useAppStore((s) => s.questionBubblesById)
  const askWizardsById = useAppStore((s) => s.askWizardsById)
  const refreshAllAskWizards = useAppStore((s) => s.refreshAllAskWizards)
  const refreshQuestionBubbles = useAppStore((s) => s.refreshQuestionBubbles)

  const [notesById, setNotesById] = useState<Record<string, string>>({})
  const [selectedOptionsById, setSelectedOptionsById] = useState<Record<string, string[]>>({})
  const [activeActionById, setActiveActionById] = useState<Record<string, string>>({})

  const allKnownSessionIds = useMemo(() => {
    const ids = new Set<string>()
    if (activeSessionId) ids.add(activeSessionId)
    for (const s of sessions) ids.add(s.session_id)
    for (const sid of Object.keys(snapshots)) ids.add(sid)
    for (const run of activeRuns) {
      if (run.session_id) ids.add(run.session_id)
    }
    for (const entry of entries) {
      const sid =
        entry.detail.kind === 'bot_question' || entry.detail.kind === 'tool_approval'
          ? entry.detail.session_id
          : entry.detail.kind === 'recovery_checkpoint'
            ? entry.detail.entry.session_id
            : null
      if (sid) ids.add(sid)
    }
    return [...ids]
  }, [activeSessionId, sessions, snapshots, activeRuns, entries])

  const allKnownSessionIdsKey = allKnownSessionIds.join(',')

  useEffect(() => {
    void refreshNeedsYou(null)
    const ids = allKnownSessionIdsKey ? allKnownSessionIdsKey.split(',') : []
    if (ids.length > 0) {
      void refreshAllAskWizards(ids, true)
      for (const sid of ids) {
        void refreshQuestionBubbles(sid, false)
      }
    }
  }, [refreshNeedsYou, refreshAllAskWizards, refreshQuestionBubbles, allKnownSessionIdsKey])

  const pendingQuestionBubbles = useMemo(
    () =>
      Object.values(questionBubblesById)
        .filter((b) => (b.state ?? 'pending') === 'pending')
        .sort((a, b) => b.updated_at_ms - a.updated_at_ms),
    [questionBubblesById],
  )

  const { activeWizards, expiredWizards, coveredWizardEntryIds } = useMemo(() => {
    const actionable = Object.values(askWizardsById)
      .filter((w) => {
        const st = w.state ?? 'pending'
        return st === 'pending' || st === 'drafted' || st === 'expired_to_needs_you'
      })
      .sort((a, b) => b.updated_at_ms - a.updated_at_ms)

    const seenKeys = new Set<string>()
    const active: AskWizardView[] = []
    const expired: AskWizardView[] = []

    for (const w of actionable) {
      const nyId = w.needs_you_item_id?.trim() || null
      const wizId = w.wizard_id.trim()
      if ((nyId && seenKeys.has(nyId)) || (wizId && seenKeys.has(wizId))) continue
      if (nyId) seenKeys.add(nyId)
      if (wizId) seenKeys.add(wizId)
      if ((w.state ?? 'pending') === 'expired_to_needs_you') {
        expired.push(w)
      } else {
        active.push(w)
      }
    }

    return {
      activeWizards: active,
      expiredWizards: expired,
      coveredWizardEntryIds: seenKeys,
    }
  }, [askWizardsById])

  const visibleEntries = useMemo(
    () => entries.filter((entry) => !coveredWizardEntryIds.has(entry.item_id.trim())),
    [entries, coveredWizardEntryIds],
  )

  const handleOpenSession = (sessionId: string) => {
    void selectSession(sessionId)
    setActiveView('chat')
  }

  const localizePatrolText = (raw: string): string => {
    switch (raw.trim()) {
      case 'Review project rules':
        return t('needsYou.patrolReviewProjectRulesTitle')
      case 'The selected project has no saved rules.':
        return t('needsYou.patrolReviewProjectRulesSummary')
      case 'Review workspace selection':
        return t('needsYou.patrolReviewWorkspaceTitle')
      case 'This bot has no default workspace.':
        return t('needsYou.patrolReviewWorkspaceSummary')
      default:
        return raw
    }
  }

  const localizeEntryTitle = (raw: string): string => {
    if (raw === 'Tool permission') return t('needsYou.toolPermissionTitle')
    if (raw === 'Recovery review') return t('needsYou.recoveryReviewTitle')
    const daemonMapped = localizeDaemonPromptText(raw, t)
    if (daemonMapped !== raw) return daemonMapped
    return localizePatrolText(raw)
  }

  const isRecoveryEntryWorkspaceBound = (entry: NeedsYouEntry): boolean => {
    if (entry.workspace_scope_id != null) return true
    const sid =
      entry.detail.kind === 'recovery_checkpoint' ? entry.detail.entry.session_id : null
    if (!sid) return false
    const snapWs = snapshots[sid]?.summary.workspace
    if (snapWs) return snapWs.kind !== 'unbound'
    const sessWs = sessions.find((s) => s.session_id === sid)?.workspace
    if (sessWs) return sessWs.kind !== 'unbound'
    return false
  }

  const localizeEntrySummary = (raw: string, opts?: { workspaceBound?: boolean }): string => {
    const recoveryMapped = localizeRecoverySummary(raw, t, opts)
    if (recoveryMapped !== raw) return recoveryMapped
    const daemonMapped = localizeDaemonPromptText(raw, t)
    if (daemonMapped !== raw) return daemonMapped
    const receiptMapped = localizeToolReceiptSummary(raw, { workspaceBound: opts?.workspaceBound })
    if (receiptMapped !== raw) return receiptMapped
    return localizePatrolText(raw)
  }

  const resolveWorkspaceBadge = (
    scopeId: string | null | undefined,
    entrySessionId?: string | null,
  ): string | null => {
    if (!scopeId) return null
    const proj = projects.find(
      (p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === scopeId,
    )
    if (proj && proj.workspace.kind !== 'unbound') {
      return proj.display_name || readableWorkspaceName(proj.workspace, scopeId)
    }
    const bw = boundWorkspaces.find((w) => w.scope_id === scopeId)
    if (bw) return readableWorkspaceName(bw, scopeId)
    const sess = sessions.find(
      (s) => s.workspace.kind !== 'unbound' && s.workspace.scope_id === scopeId,
    )
    if (sess && sess.workspace.kind !== 'unbound') {
      return readableWorkspaceName(sess.workspace, scopeId)
    }
    const directSnapWs = entrySessionId ? snapshots[entrySessionId]?.summary.workspace : undefined
    if (directSnapWs && directSnapWs.kind !== 'unbound' && directSnapWs.scope_id === scopeId) {
      return readableWorkspaceName(directSnapWs, scopeId)
    }
    for (const snap of Object.values(snapshots)) {
      const ws = snap.summary.workspace
      if (ws.kind !== 'unbound' && ws.scope_id === scopeId) {
        return readableWorkspaceName(ws, scopeId)
      }
    }
    return null
  }

  const toggleOption = (itemId: string, optionId: string, allowMultiple: boolean) => {
    setSelectedOptionsById((prev) => {
      const cur = prev[itemId] ?? []
      if (!allowMultiple) return { ...prev, [itemId]: [optionId] }
      return {
        ...prev,
        [itemId]: cur.includes(optionId) ? cur.filter((x) => x !== optionId) : [...cur, optionId],
      }
    })
  }

  const handleResolve = async (entry: NeedsYouEntry, decision: NeedsYouDecision, actionKey: string) => {
    if (activeActionById[entry.item_id]) return
    setActiveActionById((prev) => ({ ...prev, [entry.item_id]: actionKey }))
    try {
      const rawNote = notesById[entry.item_id] ?? ''
      const result = await resolveNeedsYou(entry, decision, rawNote)
      if (result === 'resolved') {
        setNotesById((prev) => {
          const next = { ...prev }
          delete next[entry.item_id]
          return next
        })
        if (entry.detail.kind === 'recovery_checkpoint') {
          clearSessionInlineError(entry.detail.entry.session_id, 'unknown_side_effect_in_flight')
          void refreshRecoveryCheckpoints(false)
          void refreshSessionSnapshot(entry.detail.entry.session_id)
        }
      }
      // On 'cancelled' (`user_cancelled`), draft note and selection remain intact with zero red error banner.
    } finally {
      setActiveActionById((prev) => {
        const next = { ...prev }
        delete next[entry.item_id]
        return next
      })
    }
  }

  const handleResolveToolApproval = async (
    entry: NeedsYouEntry,
    resolution: ToolApprovalResolution,
    actionKey: string,
  ) => {
    if (entry.detail.kind !== 'tool_approval' || activeActionById[entry.item_id]) return
    setActiveActionById((prev) => ({ ...prev, [entry.item_id]: actionKey }))
    try {
      const rawNote = notesById[entry.item_id] ?? ''
      const result = await resolveToolApproval({
        sessionId: entry.detail.session_id,
        approvalId: entry.detail.approval_id,
        resolution,
        requiresHostReceipt: entry.detail.requires_host_approval_receipt,
        entryRequiresHostReceipt: entry.requires_host_approval_receipt,
        note: rawNote,
      })
      if (result === 'resolved') {
        setNotesById((prev) => {
          const next = { ...prev }
          delete next[entry.item_id]
          return next
        })
      }
    } finally {
      setActiveActionById((prev) => {
        const next = { ...prev }
        delete next[entry.item_id]
        return next
      })
    }
  }

  return (
    <section
      data-slot="needs-you-view"
      aria-label={t('needsYou.title')}
      className="flex h-full min-w-0 flex-1 flex-col overflow-y-auto bg-[var(--app-main)] px-8 py-6"
    >
      <div className="mx-auto flex w-full max-w-[920px] flex-col gap-5">
        <header className="flex flex-wrap items-end justify-between gap-3">
          <div>
            <h1 className="text-[19px] font-semibold tracking-[-0.02em] text-ink">{t('needsYou.title')}</h1>
            <p className="mt-0.5 text-[12.5px] text-ink-2">{t('needsYou.subtitle')}</p>
          </div>
          <Button
            size="sm"
            variant="default"
            onClick={() => {
              void refreshNeedsYou(null)
              if (allKnownSessionIds.length > 0) {
                void refreshAllAskWizards(allKnownSessionIds, true)
                for (const sid of allKnownSessionIds) {
                  void refreshQuestionBubbles(sid, false)
                }
              }
            }}
          >
            <Icon name="refresh" size={13} />
            {t('common.refresh')}
          </Button>
        </header>

        {pendingQuestionBubbles.length > 0 && (
          <div className="flex flex-col gap-2.5" data-slot="needs-you-question-bubbles">
            <h2 className="text-[13px] font-semibold text-ink">
              {t('questionBubble.sectionTitle', { count: pendingQuestionBubbles.length })}
            </h2>
            {pendingQuestionBubbles.map((bubble) => (
              <QuestionBubbleCard
                key={bubble.bubble_id}
                bubble={bubble}
                onOpenParentSession={handleOpenSession}
              />
            ))}
          </div>
        )}

        {activeWizards.length > 0 && (
          <div className="flex flex-col gap-2.5" data-slot="needs-you-active-wizards">
            <h2 className="flex items-center gap-2 text-[13px] font-semibold text-ink">
              <span>{t('askWizard.title')}</span>
              <Badge variant="neutral" className="font-mono tabular-nums">
                {activeWizards.length}
              </Badge>
            </h2>
            {activeWizards.map((wiz) => {
              const isHighlighted = Boolean(
                highlightedNeedsYouId &&
                  (highlightedNeedsYouId === wiz.needs_you_item_id || highlightedNeedsYouId === wiz.wizard_id),
              )
              return (
                <div
                  key={wiz.wizard_id}
                  data-needs-you-wizard-item={wiz.needs_you_item_id ?? wiz.wizard_id}
                  data-needs-you-highlighted={isHighlighted ? 'true' : undefined}
                  className={isHighlighted ? 'rounded-[var(--r-card)] ring-2 ring-[var(--orange)]' : undefined}
                >
                  <AskQuestionWizardCard
                    wizard={wiz}
                    surface="needs_you"
                    onOpenSession={handleOpenSession}
                  />
                </div>
              )
            })}
          </div>
        )}

        {expiredWizards.length > 0 && (
          <div className="flex flex-col gap-2.5" data-slot="needs-you-expired-wizards">
            <h2 className="text-[13px] font-semibold text-ink">
              {t('askWizard.expiredSectionTitle', { count: expiredWizards.length })}
            </h2>
            {expiredWizards.map((wiz) => {
              const isHighlighted = Boolean(
                highlightedNeedsYouId &&
                  (highlightedNeedsYouId === wiz.needs_you_item_id || highlightedNeedsYouId === wiz.wizard_id),
              )
              return (
                <div
                  key={wiz.wizard_id}
                  data-needs-you-wizard-item={wiz.needs_you_item_id ?? wiz.wizard_id}
                  data-needs-you-highlighted={isHighlighted ? 'true' : undefined}
                  className={isHighlighted ? 'rounded-[var(--r-card)] ring-2 ring-[var(--orange)]' : undefined}
                >
                  <AskQuestionWizardCard
                    wizard={wiz}
                    surface="needs_you"
                    onOpenSession={handleOpenSession}
                  />
                </div>
              )
            })}
          </div>
        )}

        {visibleEntries.length === 0 &&
        pendingQuestionBubbles.length === 0 &&
        activeWizards.length === 0 &&
        expiredWizards.length === 0 ? (
          <Empty
            icon="circle-check"
            title={t('needsYou.emptyTitle')}
            desc={t('needsYou.emptyDesc')}
          />
        ) : visibleEntries.length > 0 ? (
          <div className="flex flex-col gap-3">
            {visibleEntries.map((entry) => {
              const activeAction = activeActionById[entry.item_id] ?? null
              const busy =
                activeAction !== null ||
                resolvingId === entry.item_id ||
                (entry.detail.kind === 'tool_approval' && resolvingToolApprovalId === entry.detail.approval_id)
              const botName = entry.bot_id
                ? bots.find((b) => b.bot_id === entry.bot_id)?.display_name
                : undefined
              const entrySessionId =
                entry.detail.kind === 'tool_approval'
                  ? entry.detail.session_id
                  : entry.detail.kind === 'recovery_checkpoint'
                    ? entry.detail.entry.session_id
                    : null
              const workspaceBadge = resolveWorkspaceBadge(entry.workspace_scope_id, entrySessionId)
              const recoveryWorkspaceBound =
                entry.detail.kind === 'recovery_checkpoint'
                  ? isRecoveryEntryWorkspaceBound(entry)
                  : undefined
              const displayTitle = localizeEntryTitle(entry.title)
              const displaySummary = localizeEntrySummary(
                entry.summary,
                recoveryWorkspaceBound !== undefined
                  ? { workspaceBound: recoveryWorkspaceBound }
                  : undefined,
              )
              const noteVal = notesById[entry.item_id] ?? ''
              const selectedOpts = selectedOptionsById[entry.item_id] ?? []

              const isHighlighted = highlightedNeedsYouId === entry.item_id

              return (
                <Card
                  key={entry.item_id}
                  data-needs-you-card={entry.item_id}
                  data-needs-you-highlighted={isHighlighted ? 'true' : undefined}
                  className={[
                    'flex min-w-0 flex-col gap-3 overflow-hidden p-4',
                    isHighlighted ? 'ring-2 ring-[var(--orange)]' : '',
                    entry.severity === 'high'
                      ? 'border-l-2 border-l-[var(--red)]'
                      : entry.severity === 'medium'
                        ? 'border-l-2 border-l-[var(--orange)]'
                        : '',
                  ].join(' ')}
                >
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="min-w-0 break-words text-[14px] font-semibold text-ink">{displayTitle}</h2>
                        <Badge variant="neutral">
                          <Dot
                            tone={
                              entry.severity === 'high' ? 'err' : entry.severity === 'medium' ? 'warn' : 'off'
                            }
                          />
                          {t(`needsYou.severity.${entry.severity}`)}
                        </Badge>
                        {entry.requires_host_approval_receipt && (
                          <Badge variant="line" data-needs-you-native-attested>
                            <Icon name="shield" size={11} />
                            {t('needsYou.nativeAttestedBadge')}
                          </Badge>
                        )}
                        {workspaceBadge && (
                          <Badge variant="line" data-needs-you-workspace className="max-w-[240px]">
                            <Icon name="folder" size={11} className="shrink-0" />
                            <span className="truncate">{workspaceBadge}</span>
                          </Badge>
                        )}
                        {botName && <span className="hx-role-pill">{botName}</span>}
                      </div>
                      <p className="mt-1 break-words [overflow-wrap:anywhere] text-[12.5px] leading-relaxed text-ink-2">
                        {displaySummary}
                      </p>
                    </div>
                  </div>

                  {/* Typed Detail Surface */}
                  {entry.detail.kind === 'hook_approval' && (
                    <div className="min-w-0 overflow-hidden rounded-[var(--r-sm)] bg-inset p-3 text-[12px] ring-1 ring-line-soft">
                      <div className="flex flex-wrap items-center justify-between gap-2 font-mono text-[11px] text-ink-2">
                        <span className="min-w-0 break-all">
                          {entry.detail.summary.action.kind === 'push'
                            ? `git push ${entry.detail.summary.action.remote}`
                            : entry.detail.summary.action.setup_label}
                        </span>
                        <span className="min-w-0 break-all text-ink-3" title={entry.detail.summary.combined_digest}>
                          SHA-256: {entry.detail.summary.combined_digest.slice(0, 16)}…
                        </span>
                      </div>
                      {entry.detail.summary.hooks.length > 0 && (
                        <ul className="mt-2 space-y-1 text-[11.5px] text-ink-2">
                          {entry.detail.summary.hooks.map((h) => (
                            <li key={h.identity.sha256} className="min-w-0 break-all font-mono">
                              • {h.relative_label} ({h.identity.sha256.slice(0, 12)}…)
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  )}

                  {entry.detail.kind === 'recovery_checkpoint' && (() => {
                    const cp = entry.detail.entry
                    const isLiveCp = isLiveRecoverySummary(cp.summary)
                    const wsBound = recoveryWorkspaceBound !== false
                    const detailReason =
                      cp.disposition.kind === 'pending_human_approval_review' || cp.has_pending_human_approval
                        ? isLiveCp
                          ? t('recovery.bannerPendingApprovalLive')
                          : t('recovery.bannerPendingApproval')
                        : cp.disposition.kind === 'halted_max_attempts'
                          ? t('recovery.bannerHalted')
                          : !wsBound
                            ? isLiveCp
                              ? t('recovery.bannerUnknownProcessUnbound')
                              : t('recovery.bannerUnknownProcessRestartUnbound')
                            : isLiveCp
                              ? t('recovery.bannerUnknownWriteLive')
                              : cp.summary.trim() === 'External write requires reconciliation'
                                ? t('recovery.bannerUnknownWrite')
                                : null
                    return (
                      <div
                        data-recovery-mode={isLiveCp ? 'live' : 'restart'}
                        data-recovery-workspace-bound={wsBound ? 'true' : 'false'}
                        className="min-w-0 overflow-hidden rounded-[var(--r-sm)] bg-inset p-3 text-[12px] text-ink-2 ring-1 ring-line-soft"
                      >
                        <div className="min-w-0 break-words [overflow-wrap:anywhere] font-medium text-ink">
                          {localizeEntrySummary(cp.summary, { workspaceBound: wsBound })}
                        </div>
                        {detailReason && (
                          <div className="mt-1 min-w-0 break-words [overflow-wrap:anywhere] text-[11.5px] text-ink-2">
                            {detailReason}
                          </div>
                        )}
                        {cp.has_unknown_external_write && (
                          <div className="mt-1.5 flex items-center gap-1.5 text-[11.5px] text-orange-ink">
                            <Icon name="warn" size={12} className="shrink-0" />
                            <span className="min-w-0 break-words">
                              {t(
                                wsBound
                                  ? 'needsYou.unknownExternalWriteWarn'
                                  : 'needsYou.unknownProcessCleanupWarnUnbound',
                              )}
                            </span>
                          </div>
                        )}
                      </div>
                    )
                  })()}

                  {entry.detail.kind === 'look_around_suggestion' && (
                    <div className="min-w-0 overflow-hidden rounded-[var(--r-sm)] bg-inset p-3 text-[12px] text-ink-2 ring-1 ring-line-soft">
                      <div className="min-w-0 break-words font-medium text-ink">
                        {localizePatrolText(entry.detail.suggestion.title)}
                      </div>
                      <p className="mt-1 break-words [overflow-wrap:anywhere] text-ink-2">
                        {localizePatrolText(entry.detail.suggestion.evidence_summary)}
                      </p>
                    </div>
                  )}

                  {entry.detail.kind === 'bot_question' && (
                    <div className="flex flex-col gap-2">
                      <p className="text-[12.5px] font-medium text-ink">
                        {localizeDaemonPromptText(entry.detail.question, t)}
                      </p>
                      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                        {entry.detail.options.map((opt) => {
                          const { cleanLabel, isRecommended } = parseOptionRecommendedLabel(
                            opt.label,
                            opt.recommended,
                          )
                          return (
                            <SelectableOptionCard
                              key={opt.option_id}
                              compact
                              selected={selectedOpts.includes(opt.option_id)}
                              onClick={() =>
                                toggleOption(
                                  entry.item_id,
                                  opt.option_id,
                                  entry.detail.kind === 'bot_question' ? entry.detail.allow_multiple : false,
                                )
                              }
                              title={localizeDaemonPromptText(cleanLabel, t)}
                              description={opt.description ? localizeDaemonPromptText(opt.description, t) : opt.description}
                              badge={
                                isRecommended ? (
                                  <Badge variant="neutral" data-needs-you-recommended={opt.option_id}>
                                    {t('needsYou.recommended')}
                                  </Badge>
                                ) : undefined
                              }
                            />
                          )
                        })}
                      </div>
                    </div>
                  )}

                  {entry.detail.kind === 'tool_approval' && (() => {
                    const cleanTarget = cleanAffectedTargetSummary(entry.detail.target) || entry.detail.target
                    return (
                      <div
                        data-needs-you-tool-approval={entry.detail.approval_id}
                        className="min-w-0 overflow-hidden rounded-[var(--r-sm)] bg-inset p-3 text-[12px] text-ink-2 ring-1 ring-line-soft"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
                          <span className="min-w-0 break-all font-semibold text-ink">
                            {localizeToolActionName(entry.detail.tool_name)}
                          </span>
                          <Badge variant="line">{entry.detail.tier.toUpperCase()}</Badge>
                        </div>
                        <div
                          data-needs-you-tool-target
                          className="mt-1 min-w-0 break-all font-mono text-[11px] text-ink-3"
                          title={cleanTarget}
                        >
                          {cleanTarget}
                        </div>
                      </div>
                    )
                  })()}

                  {/* Optional Note (exact raw string preserved when non-empty, null when blank) */}
                  <NeedsYouNoteField
                    itemId={entry.item_id}
                    value={noteVal}
                    placeholder={t('needsYou.notePlaceholder')}
                    onChange={(next) => setNotesById((prev) => ({ ...prev, [entry.item_id]: next }))}
                  />

                  {/* Action Buttons (never attach context menus to approval buttons) */}
                  <div className="flex flex-wrap items-center justify-end gap-2">
                    {entry.detail.kind === 'hook_approval' && (
                      <>
                        <Button
                          size="xs"
                          variant="ghost"
                          autoFocus={entry.severity === 'high'}
                          loading={activeAction === 'deny'}
                          disabled={busy}
                          data-needs-you-deny={entry.item_id}
                          onClick={() => void handleResolve(entry, { kind: 'deny' }, 'deny')}
                        >
                          {t('needsYou.deny')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={activeAction === 'approve'}
                          disabled={busy}
                          data-needs-you-approve={entry.item_id}
                          onClick={() => void handleResolve(entry, { kind: 'approve' }, 'approve')}
                        >
                          <Icon name="shield" size={12} />
                          {t('needsYou.approve')}
                        </Button>
                      </>
                    )}

                    {entry.detail.kind === 'recovery_checkpoint' && (
                      <>
                        <Button
                          size="xs"
                          variant="ghost"
                          loading={activeAction === 'abandon'}
                          disabled={busy}
                          onClick={() =>
                            void handleResolve(
                              entry,
                              {
                                kind: 'confirm_recovery',
                                decision: 'abandon',
                                new_command_id: null,
                              },
                              'abandon',
                            )
                          }
                        >
                          {t('recovery.abandon')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={activeAction === 'confirm_resume'}
                          disabled={busy}
                          data-needs-you-recovery-confirm={entry.item_id}
                          onClick={() =>
                            void handleResolve(
                              entry,
                              {
                                kind: 'confirm_recovery',
                                decision: 'confirm_resume',
                                new_command_id: null,
                              },
                              'confirm_resume',
                            )
                          }
                        >
                          {t('recovery.confirmResume')}
                        </Button>
                      </>
                    )}

                    {entry.detail.kind === 'look_around_suggestion' && (
                      <>
                        <Button
                          size="xs"
                          variant="ghost"
                          loading={activeAction === 'dismiss'}
                          disabled={busy}
                          onClick={() => void handleResolve(entry, { kind: 'dismiss' }, 'dismiss')}
                        >
                          {t('needsYou.dismiss')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={activeAction === 'approve'}
                          disabled={busy}
                          onClick={() => void handleResolve(entry, { kind: 'approve' }, 'approve')}
                        >
                          {t('needsYou.acceptDispatch')}
                        </Button>
                      </>
                    )}

                    {entry.detail.kind === 'bot_question' && (
                      <>
                        <Button
                          size="xs"
                          variant="ghost"
                          loading={activeAction === 'dismiss'}
                          disabled={busy}
                          onClick={() => void handleResolve(entry, { kind: 'dismiss' }, 'dismiss')}
                        >
                          {t('needsYou.dismiss')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={activeAction === 'select_options'}
                          disabled={busy || selectedOpts.length === 0}
                          onClick={() =>
                            void handleResolve(
                              entry,
                              { kind: 'select_options', option_ids: selectedOpts },
                              'select_options',
                            )
                          }
                        >
                          {t('needsYou.submitChoice')}
                        </Button>
                      </>
                    )}

                    {entry.detail.kind === 'tool_approval' && (
                      <div
                        className="flex flex-wrap items-center gap-2"
                        onContextMenu={(e) => e.preventDefault()}
                      >
                        <Button
                          size="xs"
                          variant="ghost"
                          autoFocus={entry.severity === 'high'}
                          loading={activeAction === 'rejected'}
                          disabled={busy}
                          data-needs-you-tool-reject={entry.detail.approval_id}
                          onClick={() => void handleResolveToolApproval(entry, 'rejected', 'rejected')}
                        >
                          {t('toolCard.rejectBtn')}
                        </Button>
                        <Button
                          size="xs"
                          variant="default"
                          loading={activeAction === 'approved_once'}
                          disabled={busy}
                          data-needs-you-tool-approve-once={entry.detail.approval_id}
                          onClick={() =>
                            void handleResolveToolApproval(entry, 'approved_once', 'approved_once')
                          }
                        >
                          {t('toolCard.approveOnceBtn')}
                        </Button>
                        <Button
                          size="xs"
                          variant="primary"
                          loading={activeAction === 'approved_session'}
                          disabled={busy}
                          data-needs-you-tool-approve-session={entry.detail.approval_id}
                          onClick={() =>
                            void handleResolveToolApproval(entry, 'approved_session', 'approved_session')
                          }
                        >
                          <Icon name="shield" size={12} />
                          {t('toolCard.approveSessionBtn')}
                        </Button>
                      </div>
                    )}
                  </div>
                </Card>
              )
            })}
          </div>
        ) : null}
      </div>
    </section>
  )
}
