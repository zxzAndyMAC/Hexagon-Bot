// P1-5 In-turn Multi-Question AskWizard Card & Child-Task QuestionBubble Card.
// Invariants:
// - Supports 1..=4 questions with keyboard-accessible stepper, single/multi-select, recommended badge,
//   `allow_custom_text` input, and `context_refs`.
// - Lossless drafts keyed by `(wizard_id, question_id)` survive step switching, option toggles,
//   unrelated stream updates, and `expired_to_needs_you` handoff.
// - `QuestionBubbleCard` displays parent/child provenance + monotonic `bubble_epoch` and dispatches
//   epoch-checked replies/dismissals.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ArrowLeft,
  ArrowRight,
  Check,
  Clock,
  ExternalLink,
  FileCode2,
  GitBranch,
  HelpCircle,
  MessageSquareReply,
  ShieldAlert,
  Sparkles,
  X,
} from 'lucide-react'
import type {
  AskWizardState,
  AskWizardView,
  QuestionBubbleView,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { localizeDaemonPromptText, parseOptionRecommendedLabel } from '@/lib/formatProtocolError'
import {
  EMPTY_WIZARD_DRAFT_ANSWER,
  wizardDraftKey,
} from '@/stores/askCollabSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card } from '@/components/ui/card'
import { Dot } from '@/components/ui/dot'
import { Textarea } from '@/components/ui/input'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'

export interface AskQuestionWizardCardProps {
  wizard: AskWizardView
  surface?: 'chat' | 'needs_you'
  onOpenNeedsYou?: (itemId?: string | null) => void
  onOpenSession?: (sessionId: string) => void
  onOpenFile?: (path: string, line?: number) => void
}

function wizardStateBadgeMeta(
  state: AskWizardState,
  t: (k: string) => string,
): { tone: 'on' | 'warn' | 'err' | 'off' | 'info'; label: string } {
  switch (state) {
    case 'submitted':
      return { tone: 'on', label: t('askWizard.state.submitted') }
    case 'drafted':
      return { tone: 'info', label: t('askWizard.state.drafted') }
    case 'expired_to_needs_you':
      return { tone: 'warn', label: t('askWizard.state.expiredToNeedsYou') }
    case 'cancelled':
      return { tone: 'off', label: t('askWizard.state.cancelled') }
    case 'pending':
    default:
      return { tone: 'info', label: t('askWizard.state.pending') }
  }
}

export function AskQuestionWizardCard({
  wizard,
  surface = 'chat',
  onOpenNeedsYou,
  onOpenSession,
  onOpenFile,
}: AskQuestionWizardCardProps) {
  const { t } = useTranslation()
  const draftsByKey = useAppStore((s) => s.askWizardDraftsByKey)
  const stepIndex = useAppStore((s) => s.askWizardStepById[wizard.wizard_id] ?? 0)
  const busy = useAppStore((s) => Boolean(s.askWizardBusyById[wizard.wizard_id]))
  const error = useAppStore((s) => s.askWizardErrorById[wizard.wizard_id] ?? null)

  const setAskWizardStep = useAppStore((s) => s.setAskWizardStep)
  const updateAskWizardDraft = useAppStore((s) => s.updateAskWizardDraft)
  const saveAskWizardDraft = useAppStore((s) => s.saveAskWizardDraft)
  const submitAskWizard = useAppStore((s) => s.submitAskWizard)
  const cancelAskWizard = useAppStore((s) => s.cancelAskWizard)
  const setActiveView = useAppStore((s) => s.setActiveView)

  const state: AskWizardState = wizard.state ?? 'pending'
  const isExpired = state === 'expired_to_needs_you'
  const isReadOnly = state === 'submitted' || state === 'cancelled'
  const totalQuestions = wizard.questions.length
  const clampedStep = Math.min(Math.max(0, stepIndex), Math.max(0, totalQuestions - 1))
  const currentQuestion = wizard.questions[clampedStep]

  const getDraftForQuestion = (questionId: string) => {
    const local = draftsByKey[wizardDraftKey(wizard.wizard_id, questionId)]
    if (local) return local
    const fromServer = (wizard.draft_answers ?? []).find((a) => a.question_id === questionId)
    return fromServer ?? EMPTY_WIZARD_DRAFT_ANSWER
  }

  const currentDraft = currentQuestion
    ? getDraftForQuestion(currentQuestion.question_id)
    : EMPTY_WIZARD_DRAFT_ANSWER

  const allQuestionsAnswered = useMemo(
    () =>
      wizard.questions.length > 0 &&
      wizard.questions.every((q) => {
        const d =
          draftsByKey[wizardDraftKey(wizard.wizard_id, q.question_id)] ??
          (wizard.draft_answers ?? []).find((a) => a.question_id === q.question_id)
        const hasChoice = (d?.selected_option_ids?.length ?? 0) > 0
        const hasText = Boolean(d?.custom_text && d.custom_text.trim().length > 0)
        return hasChoice || hasText
      }),
    [wizard.questions, wizard.wizard_id, wizard.draft_answers, draftsByKey],
  )

  const stateMeta = wizardStateBadgeMeta(state, t)

  const handleToggleOption = (optionId: string) => {
    if (!currentQuestion || isReadOnly || busy) return
    const prevSelected = currentDraft.selected_option_ids ?? []
    const nextSelected = currentQuestion.multi_select
      ? prevSelected.includes(optionId)
        ? prevSelected.filter((id) => id !== optionId)
        : [...prevSelected, optionId]
      : [optionId]
    updateAskWizardDraft(wizard.wizard_id, {
      question_id: currentQuestion.question_id,
      selected_option_ids: nextSelected,
      custom_text: currentDraft.custom_text ?? null,
    })
  }

  const handleCustomTextChange = (nextText: string) => {
    if (!currentQuestion || isReadOnly || busy) return
    updateAskWizardDraft(wizard.wizard_id, {
      question_id: currentQuestion.question_id,
      selected_option_ids: [...(currentDraft.selected_option_ids ?? [])],
      custom_text: nextText,
    })
  }

  const handleGoToStep = (nextIdx: number) => {
    setAskWizardStep(wizard.wizard_id, nextIdx)
    if (!isReadOnly && !isExpired && !busy) {
      void saveAskWizardDraft(wizard.wizard_id)
    }
  }

  const handleOpenNeedsYou = () => {
    if (onOpenNeedsYou) {
      onOpenNeedsYou(wizard.needs_you_item_id ?? null)
    } else {
      setActiveView('needs-you')
    }
  }

  if (!currentQuestion) return null

  return (
    <Card
      data-slot="ask-question-wizard-card"
      data-wizard-id={wizard.wizard_id}
      data-wizard-state={state}
      className="flex min-w-0 flex-col gap-3 p-4"
    >
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <HelpCircle className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <span className="truncate text-[13.5px] font-semibold text-ink">{t('askWizard.title')}</span>
          <Badge variant="neutral" data-wizard-state-badge={state}>
            <Dot tone={stateMeta.tone} />
            {stateMeta.label}
          </Badge>
        </div>
        <div className="flex items-center gap-2">
          {surface === 'needs_you' && onOpenSession && wizard.session_id && (
            <Button
              size="xs"
              variant="ghost"
              data-wizard-open-session={wizard.session_id}
              onClick={() => onOpenSession(wizard.session_id)}
            >
              <ExternalLink className="size-3" />
              {t('projects.openChat')}
            </Button>
          )}
          <span
            data-wizard-step-counter
            className="font-mono text-[11.5px] text-ink-3 tabular-nums"
          >
            {t('askWizard.stepCounter', { current: clampedStep + 1, total: totalQuestions })}
          </span>
        </div>
      </div>

      {/* Accessible Stepper */}
      {totalQuestions > 1 && (
        <div
          role="tablist"
          aria-label={t('askWizard.stepperAria')}
          className="flex flex-wrap items-center gap-1.5"
        >
          {wizard.questions.map((q, idx) => {
            const active = idx === clampedStep
            const qDraft = getDraftForQuestion(q.question_id)
            const answered =
              (qDraft.selected_option_ids?.length ?? 0) > 0 ||
              Boolean(qDraft.custom_text?.trim())
            return (
              <button
                key={q.question_id}
                type="button"
                role="tab"
                aria-selected={active}
                aria-current={active ? 'step' : undefined}
                data-wizard-step-tab={idx}
                onClick={() => handleGoToStep(idx)}
                className={[
                  'hx-focus inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11.5px] transition-colors',
                  active
                    ? 'bg-accent-tint font-semibold text-accent-ink ring-1 ring-line-strong'
                    : 'bg-inset text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <span className="font-mono tabular-nums">{idx + 1}</span>
                <span className="max-w-[140px] truncate">{localizeDaemonPromptText(q.header, t)}</span>
                {answered && <Check className="size-3 text-green-ink" aria-hidden="true" />}
              </button>
            )
          })}
        </div>
      )}

      {/* Expired-to-Needs-You handoff banner (preserves drafts visibly) */}
      {state === 'expired_to_needs_you' && (
        <div
          role="status"
          data-wizard-expired-banner
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-orange-ink ring-1 ring-line"
        >
          <div className="flex items-center gap-2">
            <Clock className="size-3.5 shrink-0" aria-hidden="true" />
            <span>{t('askWizard.expiredBanner')}</span>
          </div>
          {surface !== 'needs_you' && (
            <Button
              size="xs"
              variant="default"
              data-wizard-open-needs-you
              onClick={handleOpenNeedsYou}
            >
              <ExternalLink className="size-3" />
              {t('askWizard.openNeedsYouBtn')}
            </Button>
          )}
        </div>
      )}

      {/* Active Question Content */}
      <div className="flex flex-col gap-2.5" data-wizard-question-id={currentQuestion.question_id}>
        <div>
          <div className="flex flex-wrap items-center gap-1.5">
            <h4 className="text-[13px] font-semibold text-ink">
              {localizeDaemonPromptText(currentQuestion.header, t)}
            </h4>
            <Badge variant="line">
              {currentQuestion.multi_select
                ? t('askWizard.multiSelectBadge')
                : t('askWizard.singleSelectBadge')}
            </Badge>
          </div>
          <p className="mt-1 text-[12.5px] leading-relaxed text-ink-2">
            {localizeDaemonPromptText(currentQuestion.prompt, t)}
          </p>
        </div>

        {/* Context file refs */}
        {currentQuestion.context_refs && currentQuestion.context_refs.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5" data-wizard-context-refs>
            {currentQuestion.context_refs.map((ref, idx) => {
              const loc =
                ref.line_start != null
                  ? ref.line_end != null && ref.line_end !== ref.line_start
                    ? `${ref.rel_path}:${ref.line_start}-${ref.line_end}`
                    : `${ref.rel_path}:${ref.line_start}`
                  : ref.rel_path
              return onOpenFile ? (
                <button
                  key={`${ref.rel_path}-${idx}`}
                  type="button"
                  onClick={() => onOpenFile(ref.rel_path, ref.line_start ?? undefined)}
                  className="hx-focus inline-flex items-center gap-1 rounded-[var(--r-sm)] bg-inset px-2 py-0.5 font-mono text-[11px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink"
                >
                  <FileCode2 className="size-3 text-ink-3" aria-hidden="true" />
                  <span>{ref.label ? `${ref.label} (${loc})` : loc}</span>
                </button>
              ) : (
                <Badge key={`${ref.rel_path}-${idx}`} variant="line" className="font-mono text-[11px]">
                  <FileCode2 className="size-3" />
                  {ref.label ? `${ref.label} (${loc})` : loc}
                </Badge>
              )
            })}
          </div>
        )}

        {/* Option cards */}
        <div
          role={currentQuestion.multi_select ? 'group' : 'radiogroup'}
          aria-label={localizeDaemonPromptText(currentQuestion.header, t)}
          className="grid grid-cols-1 gap-2 sm:grid-cols-2"
        >
          {currentQuestion.options.map((opt) => {
            const selected = (currentDraft.selected_option_ids ?? []).includes(opt.option_id)
            const { cleanLabel, isRecommended } = parseOptionRecommendedLabel(opt.label, opt.recommended)
            return (
              <SelectableOptionCard
                key={opt.option_id}
                compact
                selected={selected}
                disabled={isReadOnly || busy}
                data-wizard-option={opt.option_id}
                title={localizeDaemonPromptText(cleanLabel, t)}
                description={opt.description ? localizeDaemonPromptText(opt.description, t) : undefined}
                badge={
                  isRecommended ? (
                    <Badge variant="neutral" data-wizard-recommended={opt.option_id}>
                      <Sparkles className="size-2.5" />
                      {t('askWizard.recommendedBadge')}
                    </Badge>
                  ) : undefined
                }
                onClick={() => handleToggleOption(opt.option_id)}
              />
            )
          })}
        </div>

        {/* Optional Custom Text */}
        {currentQuestion.allow_custom_text && (
          <div className="flex flex-col gap-1">
            <label className="text-[11.5px] font-medium text-ink-2">
              {t('askWizard.customTextLabel')}
            </label>
            <Textarea
              rows={2}
              disabled={isReadOnly || busy}
              value={currentDraft.custom_text ?? ''}
              onChange={(e) => handleCustomTextChange(e.target.value)}
              placeholder={t('askWizard.customTextPlaceholder')}
              aria-label={t('askWizard.customTextLabel')}
              data-wizard-custom-input={currentQuestion.question_id}
              className="text-[12px]"
            />
          </div>
        )}
      </div>

      {error && (
        <div role="alert" data-wizard-error className="text-[12px] text-red-ink">
          {error.message}
        </div>
      )}

      {/* Footer Navigation & Actions */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft pt-2.5">
        <div className="flex items-center gap-1.5">
          {totalQuestions > 1 && (
            <>
              <Button
                size="xs"
                variant="default"
                disabled={clampedStep <= 0 || busy}
                data-wizard-prev-btn
                onClick={() => handleGoToStep(clampedStep - 1)}
              >
                <ArrowLeft className="size-3" />
                {t('askWizard.prevBtn')}
              </Button>
              <Button
                size="xs"
                variant="default"
                disabled={clampedStep >= totalQuestions - 1 || busy}
                data-wizard-next-btn
                onClick={() => handleGoToStep(clampedStep + 1)}
              >
                {t('askWizard.nextBtn')}
                <ArrowRight className="size-3" />
              </Button>
            </>
          )}
        </div>

        {!isReadOnly && (
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="xs"
              variant="ghost"
              disabled={busy}
              data-wizard-cancel-btn
              onClick={() => void cancelAskWizard(wizard.wizard_id)}
            >
              <X className="size-3" />
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="primary"
              loading={busy}
              disabled={busy || !allQuestionsAnswered}
              data-wizard-submit-btn
              onClick={() => void submitAskWizard(wizard.wizard_id)}
            >
              <Check className="size-3" />
              {t('askWizard.submitBtn')}
            </Button>
          </div>
        )}
      </div>
    </Card>
  )
}

export interface QuestionBubbleCardProps {
  bubble: QuestionBubbleView
  onOpenParentSession?: (parentSessionId: string) => void
  onOpenFile?: (path: string, line?: number) => void
}

export function QuestionBubbleCard({
  bubble,
  onOpenParentSession,
  onOpenFile,
}: QuestionBubbleCardProps) {
  const { t } = useTranslation()
  const busy = useAppStore((s) => Boolean(s.questionBubbleBusyById[bubble.bubble_id]))
  const error = useAppStore((s) => s.questionBubbleErrorById[bubble.bubble_id] ?? null)
  const answerQuestionBubble = useAppStore((s) => s.answerQuestionBubble)
  const dismissQuestionBubble = useAppStore((s) => s.dismissQuestionBubble)

  const [replyText, setReplyText] = useState('')
  const isProductDecision = bubble.kind === 'product_or_risk_decision'

  const handleReply = async () => {
    const trimmed = replyText.trim()
    if (!trimmed) return
    const updated = await answerQuestionBubble(
      bubble.bubble_id,
      bubble.bubble_epoch,
      trimmed,
      bubble.evidence_refs ?? [],
    )
    if (updated) setReplyText('')
  }

  return (
    <Card
      data-slot="question-bubble-card"
      data-bubble-id={bubble.bubble_id}
      data-bubble-epoch={bubble.bubble_epoch}
      data-bubble-kind={bubble.kind}
      className={[
        'flex min-w-0 flex-col gap-2.5 p-3.5',
        isProductDecision ? 'border-l-2 border-l-[var(--orange)]' : '',
      ].join(' ')}
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          {isProductDecision ? (
            <ShieldAlert className="size-4 shrink-0 text-orange-ink" aria-hidden="true" />
          ) : (
            <GitBranch className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          )}
          <Badge variant="neutral" data-bubble-kind-badge={bubble.kind}>
            <Dot tone={isProductDecision ? 'warn' : 'info'} />
            {isProductDecision
              ? t('questionBubble.kindProductOrRisk')
              : t('questionBubble.kindFactual')}
          </Badge>
          <span className="font-mono text-[11px] text-ink-3 tabular-nums" data-bubble-provenance>
            {t('questionBubble.provenance', {
              task: bubble.child_task_id,
              session: bubble.parent_session_id,
              epoch: bubble.bubble_epoch,
            })}
          </span>
        </div>
        {onOpenParentSession && (
          <Button
            size="xs"
            variant="ghost"
            data-bubble-open-parent={bubble.bubble_id}
            onClick={() => onOpenParentSession(bubble.parent_session_id)}
          >
            <ExternalLink className="size-3" />
            {t('questionBubble.openParentBtn')}
          </Button>
        )}
      </div>

      <p className="text-[11.5px] text-ink-3">
        {isProductDecision
          ? t('questionBubble.kindProductOrRiskHint')
          : t('questionBubble.kindFactualHint')}
      </p>

      <p className="break-words text-[12.5px] font-medium text-ink" data-bubble-question>
        {localizeDaemonPromptText(bubble.question, t)}
      </p>

      {bubble.evidence_refs && bubble.evidence_refs.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-bubble-evidence-refs>
          {bubble.evidence_refs.map((ref, idx) => {
            const loc = `${ref.rel_path}${ref.line_start != null ? `:${ref.line_start}` : ''}`
            return onOpenFile ? (
              <button
                key={`${ref.rel_path}-${idx}`}
                type="button"
                data-bubble-evidence-btn={`${ref.rel_path}-${idx}`}
                onClick={() => onOpenFile(ref.rel_path, ref.line_start ?? undefined)}
                className="hx-focus inline-flex items-center gap-1 rounded-[var(--r-sm)] bg-inset px-2 py-0.5 font-mono text-[11px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink"
              >
                <FileCode2 className="size-3 text-ink-3" aria-hidden="true" />
                <span>{loc}</span>
              </button>
            ) : (
              <Badge key={`${ref.rel_path}-${idx}`} variant="line" className="font-mono text-[11px]">
                <FileCode2 className="size-3" />
                {loc}
              </Badge>
            )
          })}
        </div>
      )}

      <Textarea
        rows={2}
        disabled={busy}
        value={replyText}
        onChange={(e) => setReplyText(e.target.value)}
        placeholder={t('questionBubble.replyPlaceholder')}
        aria-label={t('questionBubble.replyPlaceholder')}
        data-bubble-reply-input={bubble.bubble_id}
        className="text-[12px]"
      />

      {error && (
        <div role="alert" data-bubble-error={bubble.bubble_id} className="text-[12px] text-red-ink">
          {error.message}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-end gap-1.5">
        <Button
          size="xs"
          variant="ghost"
          disabled={busy}
          data-bubble-dismiss-btn={bubble.bubble_id}
          onClick={() => void dismissQuestionBubble(bubble.bubble_id, bubble.bubble_epoch)}
        >
          <X className="size-3" />
          {t('needsYou.dismiss')}
        </Button>
        <Button
          size="xs"
          variant="primary"
          loading={busy}
          disabled={busy || replyText.trim().length === 0}
          data-bubble-reply-btn={bubble.bubble_id}
          onClick={() => void handleReply()}
        >
          <MessageSquareReply className="size-3" />
          {t('questionBubble.replyBtn')}
        </Button>
      </div>
    </Card>
  )
}
