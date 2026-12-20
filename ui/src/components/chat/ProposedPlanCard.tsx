// P0-6 Live ProposedPlanCard (INV-ADE-02, INV-ADE-24):
// - Live `completedCount/totalSteps` progress bar + per-step plain-text `evidence_summary` pills
// - L1-anchored & version badge when approved; deterministically ignores stale lower-version updates
// - Atomic dual approval options when pending:
//   1) Primary: "Approve & Start Executing" (`workspace_auto` or `controlled_approval` / AskBeforeEdit; NEVER silent `full_autonomy`)
//   2) Secondary: "Approve (Stay Read-Only)" (no write escalation)
//   3) Reject / Request Changes with optional revision note
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type {
  ProposedPlanCard as ProposedPlanCardDto,
  SessionId,
  SessionPermissionMode,
} from '@hexagon/protocol-ts'
import { useAppStore, type ReviewProposedPlanOptions } from '@/store'
import { shouldAcceptPlanUpdate } from '@/stores/adeP0Slice'
import { isComposingEvent } from '@/keymap'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card } from '@/components/ui/card'
import { Checkbox } from '@/components/ui/checkbox'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { Progress } from '@/components/ui/progress'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'

export type PlanExecutionTargetMode = 'workspace_auto' | 'controlled_approval'

export interface ProposedPlanCardProps {
  plan: ProposedPlanCardDto
  sessionId?: SessionId
  readOnly?: boolean
  onReviewPlan?: (
    sessionId: SessionId,
    planId: string,
    approved: boolean,
    revisionNote?: string | null,
    transitionToMode?: SessionPermissionMode | null,
    options?: ReviewProposedPlanOptions,
  ) => Promise<boolean>
}

export function ProposedPlanCard({
  plan: incomingPlan,
  sessionId,
  readOnly = false,
  onReviewPlan,
}: ProposedPlanCardProps) {
  const { t } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const storeReviewPlan = useAppStore((s) => s.reviewProposedPlan)
  const storePending = useAppStore((s) => Boolean(s.planReviewPendingById[incomingPlan.plan_id]))
  const storeError = useAppStore((s) => s.planReviewErrorById[incomingPlan.plan_id] ?? null)
  const clearPlanReviewError = useAppStore((s) => s.clearPlanReviewError)

  const targetSessionId = sessionId ?? incomingPlan.session_id
  const storePlan = useAppStore((s) =>
    s.snapshots[targetSessionId]?.proposed_plans?.find((p) => p.plan_id === incomingPlan.plan_id) ?? null,
  )
  const latestSourcePlan =
    storePlan && shouldAcceptPlanUpdate(incomingPlan, storePlan) ? storePlan : incomingPlan

  // INV-ADE-24: Monotonic version guard — reject lower timestamps and same-ms step regressions.
  const [plan, setPlan] = useState<ProposedPlanCardDto>(latestSourcePlan)
  const [prevSourcePlan, setPrevSourcePlan] = useState<ProposedPlanCardDto>(latestSourcePlan)
  if (latestSourcePlan !== prevSourcePlan) {
    setPrevSourcePlan(latestSourcePlan)
    if (latestSourcePlan.plan_id !== plan.plan_id || shouldAcceptPlanUpdate(plan, latestSourcePlan)) {
      setPlan(latestSourcePlan)
    }
  }

  const [targetMode, setTargetMode] = useState<PlanExecutionTargetMode>('workspace_auto')
  const [demoConfirmed, setDemoConfirmed] = useState(false)
  const [rejectOpen, setRejectOpen] = useState(false)
  const [revisionNote, setRevisionNote] = useState('')
  const [localBusy, setLocalBusy] = useState(false)
  const [localError, setLocalError] = useState<string | null>(null)
  const submitLockRef = useRef(false)
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const reviewer = onReviewPlan ?? storeReviewPlan
  const isBusy = storePending || localBusy
  const errorText = localError ?? storeError

  const totalSteps = plan.steps.length
  const completedCount = plan.steps.filter((s) => s.completed).length
  const progressPct = totalSteps > 0 ? Math.round((completedCount / totalSteps) * 100) : 0
  const needsDemoConfirm = clientMode === 'demo' && targetMode === 'workspace_auto'

  const statusMeta =
    plan.status === 'approved'
      ? { variant: 'ok' as const, dot: 'on' as const, label: t('plan.statusApproved') }
      : plan.status === 'revision_requested'
        ? { variant: 'warn' as const, dot: 'warn' as const, label: t('plan.statusRevisionRequested') }
        : { variant: 'info' as const, dot: 'info' as const, label: t('plan.statusPending') }

  const runReview = async (
    approved: boolean,
    note: string | null,
    mode: SessionPermissionMode | null,
  ) => {
    if (readOnly || submitLockRef.current || isBusy) return
    if (approved && mode === 'workspace_auto' && clientMode === 'demo' && !demoConfirmed) {
      setLocalError(t('plan.approvalRequiredError'))
      return
    }
    const capturedClient = useAppStore.getState().client
    const capturedSession = targetSessionId
    const capturedVersion = plan.updated_at_ms

    submitLockRef.current = true
    setLocalBusy(true)
    setLocalError(null)
    clearPlanReviewError(plan.plan_id)
    try {
      const ok = await reviewer(
        capturedSession,
        plan.plan_id,
        approved,
        note,
        mode,
        mode === 'workspace_auto' && clientMode === 'demo' ? { demoApproved: demoConfirmed } : undefined,
      )
      if (!mountedRef.current || useAppStore.getState().client !== capturedClient) return
      if (ok) {
        setRejectOpen(false)
        setRevisionNote('')
        setDemoConfirmed(false)
        // Optimistically sync local card status if store snapshot wasn't mounted (e.g. standalone render),
        // strictly preserving monotonic updated_at_ms.
        setPlan((prev) =>
          prev.plan_id === plan.plan_id && prev.updated_at_ms === capturedVersion
            ? {
                ...prev,
                status: approved ? 'approved' : 'revision_requested',
                revision_note: note,
                updated_at_ms: Math.max(prev.updated_at_ms, capturedVersion),
              }
            : prev,
        )
      } else if (!useAppStore.getState().planReviewErrorById[plan.plan_id]) {
        setLocalError(t('plan.reviewFailed'))
      }
    } catch (err) {
      if (mountedRef.current && useAppStore.getState().client === capturedClient) {
        setLocalError(err instanceof Error ? err.message : t('plan.reviewFailed'))
      }
    } finally {
      submitLockRef.current = false
      if (mountedRef.current) setLocalBusy(false)
    }
  }

  return (
    <Card
      data-slot="proposed-plan-card"
      data-plan-id={plan.plan_id}
      data-plan-status={plan.status}
      data-plan-version={plan.updated_at_ms}
      className="my-3 flex flex-col gap-3 p-3.5 text-ink"
    >
      {/* Header: Title, Status, Version & L1-Anchor Fidelity */}
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <Icon name="list" size={14} className="shrink-0 text-ink-2" />
            <h3 data-plan-title className="truncate text-[13.5px] font-semibold tracking-[-0.01em] text-ink">
              {plan.title}
            </h3>
          </div>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <Badge variant={statusMeta.variant} data-plan-status-badge>
            <Dot tone={statusMeta.dot} />
            {statusMeta.label}
          </Badge>
          {plan.status === 'approved' && (
            <Badge variant="line" data-plan-l1-badge>
              <Icon name="lock" size={11} />
              {t('plan.l1AnchoredBadge')}
            </Badge>
          )}
          <Badge variant="neutral" data-plan-version-badge className="font-mono text-[10.5px] tabular-nums">
            {t('plan.versionLabel', { version: plan.updated_at_ms })}
          </Badge>
        </div>
      </div>

      {/* Live Progress Counter & Bar */}
      <div className="flex flex-col gap-1.5" data-slot="plan-progress">
        <div className="flex items-center justify-between text-[11.5px] text-ink-2">
          <span>{t('plan.progressHeading')}</span>
          <span
            data-plan-progress-label
            className="font-mono text-[11.5px] font-medium text-ink tabular-nums"
          >
            {completedCount}/{totalSteps}
          </span>
        </div>
        <Progress
          data-plan-progress-bar
          value={progressPct}
          tone={completedCount === totalSteps && totalSteps > 0 ? 'accent' : 'ink'}
          aria-label={t('plan.progressAria', { completed: completedCount, total: totalSteps })}
        />
      </div>

      {/* Step List with Plain-Text Evidence Pills */}
      {plan.steps.length > 0 && (
        <ol className="flex flex-col gap-1.5" data-slot="plan-steps">
          {plan.steps.map((step, idx) => (
            <li
              key={step.step_id}
              data-plan-step={step.step_id}
              data-plan-step-completed={step.completed ? 'true' : 'false'}
              className="flex items-start gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[12px] shadow-[inset_0_0_0_1px_var(--line-soft)]"
            >
              <span
                aria-hidden="true"
                className={[
                  'mt-0.5 grid size-4 shrink-0 place-items-center rounded-full text-[10px] font-mono tabular-nums',
                  step.completed ? 'bg-green-tint text-green-ink' : 'bg-canvas text-ink-3',
                ].join(' ')}
              >
                {step.completed ? <Icon name="check" size={11} /> : idx + 1}
              </span>
              <div className="min-w-0 flex-1">
                <div className={step.completed ? 'text-ink-2 line-through decoration-line-strong' : 'text-ink'}>
                  {step.summary}
                </div>
                {step.evidence_summary && (
                  <div className="mt-1 flex max-w-full">
                    <span
                      data-plan-step-evidence={step.step_id}
                      className="inline-block max-w-full break-words rounded-[var(--r-xs)] bg-surface px-2 py-0.5 font-mono text-[11px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line)]"
                    >
                      {step.evidence_summary}
                    </span>
                  </div>
                )}
              </div>
            </li>
          ))}
        </ol>
      )}

      {plan.revision_note && plan.status === 'revision_requested' && (
        <div
          data-plan-revision-note
          className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2"
        >
          {plan.revision_note}
        </div>
      )}

      {/* Pending Review Actions: Atomic Dual Approval + Request Changes (hidden in readOnly/archived sessions) */}
      {plan.status === 'pending' && !readOnly && (
        <div
          data-slot="plan-review-actions"
          className="flex flex-col gap-2.5 border-t border-line-soft pt-2.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[11.5px] font-medium text-ink-2">{t('plan.targetModeLabel')}</span>
            <Segmented
              value={targetMode}
              onValueChange={(v) => {
                setTargetMode(v === 'controlled_approval' ? 'controlled_approval' : 'workspace_auto')
                setLocalError(null)
              }}
              aria-label={t('plan.targetModeLabel')}
              data-plan-mode-selector
            >
              <SegmentedItem value="workspace_auto" data-plan-mode-option="workspace_auto">
                {t('plan.modeWorkspaceAuto')}
              </SegmentedItem>
              <SegmentedItem value="controlled_approval" data-plan-mode-option="controlled_approval">
                {t('plan.modeAskBeforeEdit')}
              </SegmentedItem>
            </Segmented>
          </div>

          {needsDemoConfirm && (
            <label className="flex items-start gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              <Checkbox
                data-plan-demo-confirm-checkbox
                checked={demoConfirmed}
                disabled={isBusy}
                onCheckedChange={(checked) => {
                  setDemoConfirmed(checked === true)
                  setLocalError(null)
                }}
              />
              <span>{t('plan.demoApprovalConfirm')}</span>
            </label>
          )}

          {errorText && (
            <div
              role="alert"
              data-plan-review-error
              className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-red-tint px-2.5 py-1.5 text-[11.5px] text-red-ink"
            >
              <span className="min-w-0 flex-1">{errorText}</span>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => {
                  setLocalError(null)
                  clearPlanReviewError(plan.plan_id)
                }}
                className="hx-focus shrink-0 cursor-pointer rounded p-0.5 hover:opacity-80"
              >
                <Icon name="close" size={12} />
              </button>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="xs"
              variant="primary"
              loading={isBusy}
              disabled={isBusy}
              data-plan-approve-execute-btn
              onClick={() => void runReview(true, null, targetMode)}
            >
              <Icon name="check" size={12} />
              {t('plan.approveAndExecute')}
            </Button>
            <Button
              size="xs"
              variant="default"
              disabled={isBusy}
              data-plan-approve-readonly-btn
              onClick={() => void runReview(true, null, null)}
            >
              {t('plan.approveStayReadOnly')}
            </Button>
            <Button
              size="xs"
              variant="ghost"
              disabled={isBusy}
              data-plan-request-changes-btn
              onClick={() => setRejectOpen((v) => !v)}
            >
              {t('plan.requestChanges')}
            </Button>
          </div>

          {rejectOpen && (
            <form
              className="flex items-center gap-1.5"
              onSubmit={(e) => {
                e.preventDefault()
                void runReview(false, revisionNote.trim() || null, null)
              }}
            >
              <Input
                data-plan-revision-input
                value={revisionNote}
                disabled={isBusy}
                onChange={(e) => setRevisionNote(e.target.value)}
                onKeyDown={(e) => {
                  if (isComposingEvent(e)) return
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    setRejectOpen(false)
                  }
                }}
                placeholder={t('plan.revisionPlaceholder')}
                aria-label={t('plan.revisionPlaceholder')}
                className="h-7 flex-1 text-[12px]"
              />
              <Button size="xs" variant="danger" type="submit" loading={isBusy} data-plan-revision-submit>
                {t('plan.submitRevision')}
              </Button>
            </form>
          )}
        </div>
      )}
    </Card>
  )
}
