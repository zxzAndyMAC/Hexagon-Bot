// Wave 3.5 Single-Candidate 1v1 Dual-Mode Interview Stage (<= 420L).
// Features: 44px minimal header, auto-collapsing resume summary card, Swap popover (negative tags +
// compact-inline dictation + soft warning at >=5 swaps + hard cap at 8), Peer Review button (disabled with
// honest tooltip when 0 eligible bots), direct 1-click Offer CTA, VoiceInterviewBar + inline-bar dictation.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Info,
  RefreshCw,
  UserCheck,
  Users,
} from 'lucide-react'
import {
  MAX_HIRING_INTERVIEW_TURNS,
  MAX_HIRING_SWAPS,
  type CandidateRejectTag,
  type HiringSessionView,
  type PersonaOverlay,
  type PreStudyStatus,
} from '@hexagon/protocol-ts'
import { CANDIDATE_REJECT_TAGS } from '@/lib/hiringHelpers'
import { isComposingEvent } from '@/keymap'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'
import { Textarea } from '@/components/ui/input'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'
import { InterviewPersonaMenu } from './InterviewPersonaMenu'
import { VoiceInterviewBar } from './VoiceInterviewBar'

const LEGACY_PRESTUDY_TEXT_RE = /^Studied\s+(\d+)\s+files?\s*\(~?(\d+)\s+tokens?\)\.?$/i

function formatPrestudyDisplaySummary(
  status: PreStudyStatus | undefined,
  rawSummary: string | null | undefined,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string | null {
  const trimmed = rawSummary?.trim() ?? ''
  if (status?.kind === 'completed') {
    const localized = t('hiring.prestudyCompletedSummary', {
      files: status.scanned_files,
      tokens: status.estimated_tokens,
    })
    if (!trimmed || LEGACY_PRESTUDY_TEXT_RE.test(trimmed)) return localized
    const withoutPrefix = trimmed
      .replace(/^Studied\s+\d+\s+files?\s*\(~?\d+\s+tokens?\)[.:：\s-]*/i, '')
      .trim()
    return withoutPrefix ? `${localized} · ${withoutPrefix}` : localized
  }
  if (status?.kind === 'truncated') {
    return t('hiring.prestudyTruncatedDesc', {
      scanned: status.scanned,
      total: status.total_seen,
    })
  }
  if (status?.kind === 'empty_workspace') {
    return t('hiring.prestudyEmptyDesc')
  }
  if (trimmed) {
    const legacyMatch = LEGACY_PRESTUDY_TEXT_RE.exec(trimmed)
    if (legacyMatch) {
      return t('hiring.prestudyCompletedSummary', {
        files: Number(legacyMatch[1]),
        tokens: Number(legacyMatch[2]),
      })
    }
    return trimmed
  }
  return null
}

export interface CandidateInterviewStageProps {
  session: HiringSessionView
  effectivePersona: PersonaOverlay
  isNativeCliOnly?: boolean
  onOpenProvidersSettings?: () => void
  onInterviewPersonaChange: (next: PersonaOverlay) => void
  streamingText: string
  submitting: boolean
  hiringError?: string | null
  hasEligibleVeterans: boolean
  composerDraft: string
  onComposerDraftChange: (next: string) => void
  onSendTurn: (text: string, speakReply: boolean) => void
  onSwapCandidate: (tags: CandidateRejectTag[], note: string | null) => void
  onOpenPeerReview: () => void
  onOpenOffer: () => void
  onRequestExit: () => void
}

export function CandidateInterviewStage({
  session,
  effectivePersona,
  isNativeCliOnly = false,
  onOpenProvidersSettings,
  onInterviewPersonaChange,
  streamingText,
  submitting,
  hiringError = null,
  hasEligibleVeterans,
  composerDraft,
  onComposerDraftChange,
  onSendTurn,
  onSwapCandidate,
  onOpenPeerReview,
  onOpenOffer,
  onRequestExit,
}: CandidateInterviewStageProps) {
  const { t } = useTranslation()
  const candidate = session.current_candidate
  const turns = session.interview_turns ?? []
  const userTurnCount = turns.filter((m) => m.role === 'user').length
  const maxSwaps = session.max_swaps ?? MAX_HIRING_SWAPS
  const swapCapReached = session.swap_count >= maxSwaps
  const showSwapSoftWarn = session.swap_count >= 5 && !swapCapReached
  const turnCapReached = turns.length >= MAX_HIRING_INTERVIEW_TURNS

  const [resumeOverride, setResumeOverride] = useState<boolean | null>(null)
  const [swapOpen, setSwapOpen] = useState(false)
  const [selectedTags, setSelectedTags] = useState<CandidateRejectTag[]>([])
  const [swapNote, setSwapNote] = useState('')
  const [speakReply, setSpeakReply] = useState(false)

  const composerRef = useRef<HTMLTextAreaElement | null>(null)
  const swapNoteRef = useRef<HTMLTextAreaElement | null>(null)
  const swapWrapRef = useRef<HTMLDivElement | null>(null)
  const timelineEndRef = useRef<HTMLDivElement | null>(null)

  const resumeExpanded = resumeOverride ?? userTurnCount === 0

  useEffect(() => {
    if (!swapOpen) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setSwapOpen(false) }
    }
    const onDown = (e: MouseEvent) => {
      if (swapWrapRef.current?.contains(e.target as Node)) return
      setSwapOpen(false)
    }
    window.addEventListener('keydown', onKey, true)
    document.addEventListener('mousedown', onDown)
    return () => { window.removeEventListener('keydown', onKey, true); document.removeEventListener('mousedown', onDown) }
  }, [swapOpen])

  useEffect(() => {
    timelineEndRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'end' })
  }, [turns.length, streamingText])

  if (!candidate) return null

  const toggleTag = (tag: CandidateRejectTag) => {
    setSelectedTags((prev) => (prev.includes(tag) ? prev.filter((x) => x !== tag) : [...prev, tag]))
  }

  const handleSend = () => {
    const trimmed = composerDraft.trim()
    if (!trimmed || submitting || turnCapReached) return
    onComposerDraftChange('')
    onSendTurn(trimmed, speakReply)
  }

  const handleConfirmSwap = () => {
    if (swapCapReached || submitting) return
    onSwapCandidate(selectedTags, swapNote.trim() || null)
    setSelectedTags([])
    setSwapNote('')
    setSwapOpen(false)
    setResumeOverride(null)
  }

  const prestudyDisplaySummary = formatPrestudyDisplaySummary(
    session.prestudy_status,
    session.prestudy_summary,
    t,
  )

  return (
    <div data-slot="candidate-interview-stage" className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* 44px minimal header */}
      <header className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-page px-4">
        <div className="flex min-w-0 items-center gap-2">
          <Button size="xs" variant="ghost" data-hiring-exit-btn onClick={onRequestExit}>
            <ArrowLeft className="size-3.5" />
            <span>{t('hiring.exitBtn')}</span>
          </Button>
          <BotAvatarWithPresence
            id={candidate.candidate_id}
            name={candidate.display_name}
            colorToken={candidate.color_token}
            variant="list"
            cutoutBg="page"
            status="idle"
          />
          <span className="truncate text-[13px] font-semibold text-ink" data-hiring-candidate-name>
            {candidate.display_name}
          </span>
          <InterviewPersonaMenu persona={effectivePersona} onChange={onInterviewPersonaChange} />
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {/* Swap Candidate Popover */}
          <div ref={swapWrapRef} className="relative">
            <Button
              size="xs"
              variant="default"
              loading={submitting}
              disabled={submitting}
              data-hiring-swap-btn
              aria-expanded={swapOpen && !submitting}
              onClick={() => {
                if (!submitting) setSwapOpen((v) => !v)
              }}
            >
              <RefreshCw className="size-3" />
              <span>{t('hiring.swapBtn')}</span>
              {session.swap_count > 0 && (
                <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">
                  {session.swap_count}/{maxSwaps}
                </span>
              )}
            </Button>

            {swapOpen && !submitting && (
              <div
                role="dialog"
                aria-label={t('hiring.swapPopoverTitle')}
                data-slot="hiring-swap-popover"
                className="hx-reveal absolute top-9 right-0 z-30 flex w-[290px] flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)] ring-1 ring-line"
              >
                <div className="text-[12.5px] font-semibold text-ink">{t('hiring.swapPopoverTitle')}</div>

                {showSwapSoftWarn && (
                  <div
                    role="status"
                    data-swap-soft-warning
                    className="flex items-start gap-1.5 rounded-[var(--r-xs)] border-l-2 border-l-[var(--orange)] bg-inset px-2 py-1.5 text-[11px] text-ink-2"
                  >
                    <AlertTriangle className="mt-0.5 size-3 shrink-0 text-orange-ink" />
                    <span>{t('hiring.swapSoftWarn', { count: session.swap_count })}</span>
                  </div>
                )}

                {swapCapReached ? (
                  <p data-swap-hard-cap className="text-[11.5px] text-orange-ink">
                    {t('hiring.swapHardCap', { max: maxSwaps })}
                  </p>
                ) : (
                  <>
                    <div className="flex flex-wrap gap-1">
                      {CANDIDATE_REJECT_TAGS.map((item) => {
                        const picked = selectedTags.includes(item.tag)
                        return (
                          <button
                            key={item.tag}
                            type="button"
                            data-reject-tag={item.tag}
                            aria-pressed={picked}
                            onClick={() => toggleTag(item.tag)}
                            className={[
                              'hx-focus cursor-pointer rounded-full px-2 py-0.5 text-[11px] transition-colors',
                              picked
                                ? 'bg-hover-2 font-medium text-ink ring-1 ring-line-strong'
                                : 'bg-inset text-ink-2 ring-1 ring-line-soft hover:bg-hover',
                            ].join(' ')}
                          >
                            {t(item.labelKey)}
                          </button>
                        )
                      })}
                    </div>

                    <div className="relative">
                      <Textarea
                        ref={swapNoteRef}
                        rows={2}
                        data-swap-note-textarea
                        value={swapNote}
                        onChange={(e) => setSwapNote(e.target.value)}
                        placeholder={t('hiring.swapNotePlaceholder')}
                        className="pb-8 text-[12px]"
                      />
                      <VoiceDictationControl
                        id="hiring-swap-feedback"
                        variant="compact-inline"
                        value={swapNote}
                        onChange={setSwapNote}
                        inputRef={swapNoteRef}
                      />
                    </div>

                    <Button
                      size="xs"
                      variant="ink"
                      disabled={submitting}
                      data-swap-confirm-btn
                      onClick={handleConfirmSwap}
                    >
                      {t('hiring.swapConfirmBtn')}
                    </Button>
                  </>
                )}
              </div>
            )}
          </div>

          {/* Peer Review button (Boundary #7: aria-disabled with honest tooltip when 0 veterans) */}
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="xs"
                variant="default"
                disabled={submitting}
                data-hiring-peer-review-btn
                aria-disabled={!hasEligibleVeterans || submitting ? 'true' : undefined}
                className={!hasEligibleVeterans ? 'opacity-50' : ''}
                onClick={() => {
                  if (!hasEligibleVeterans || submitting) return
                  onOpenPeerReview()
                }}
              >
                <Users className="size-3" />
                <span>{t('hiring.peerReviewBtn')}</span>
              </Button>
            </TooltipTrigger>
            <TooltipContent>
              {hasEligibleVeterans ? t('hiring.peerReviewTooltip') : t('hiring.peerReviewNoVeterans')}
            </TooltipContent>
          </Tooltip>

          {/* 1-click Offer CTA */}
          <Button
            size="xs"
            variant="ink"
            disabled={submitting}
            data-hiring-offer-btn
            onClick={() => {
              if (!submitting) onOpenOffer()
            }}
          >
            <UserCheck className="size-3" />
            <span>{t('hiring.extendOfferBtn')}</span>
          </Button>
        </div>
      </header>

      {isNativeCliOnly && (
        <div
          role="note"
          data-slot="hiring-native-cli-only-notice"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-line-soft bg-inset px-4 py-2 text-[11.5px] text-ink-2"
        >
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <Info className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
            <span className="font-medium text-ink">{t('hiring.nativeCliOnlyNoticeTitle')}</span>
            <span className="truncate">{t('hiring.nativeCliOnlyNoticeDesc')}</span>
          </div>
          {onOpenProvidersSettings && (
            <Button
              size="xs"
              variant="default"
              data-hiring-configure-provider-btn
              onClick={onOpenProvidersSettings}
            >
              {t('hiring.configureHttpProviderBtn')}
            </Button>
          )}
        </div>
      )}

      {submitting && (
        <div
          role="status"
          aria-live="polite"
          data-hiring-submitting-status
          className="flex shrink-0 items-center gap-2 border-b border-line-soft bg-inset px-4 py-1.5 text-[12px] text-ink-2"
        >
          <Spinner size={13} />
          <span className="truncate">{t('hiring.submittingBannerTitle')}</span>
        </div>
      )}

      {hiringError && (
        <div
          role="alert"
          data-hiring-inline-error
          className="flex shrink-0 items-center gap-2 border-b border-line-soft bg-inset px-4 py-2 text-[12px] text-red-ink"
        >
          <AlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
          <span className="min-w-0 flex-1 break-words">{hiringError}</span>
        </div>
      )}

      {/* Main interview column */}
      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        <div className="mx-auto flex w-full max-w-[var(--col-w,720px)] flex-col gap-3">
          {/* Auto-collapsing single candidate resume card */}
          <section
            data-slot="candidate-resume-card"
            data-expanded={resumeExpanded ? 'true' : 'false'}
            className="rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
          >
            <button
              type="button"
              data-resume-toggle
              onClick={() => setResumeOverride(!resumeExpanded)}
              className="hx-focus flex w-full cursor-pointer items-center justify-between gap-2 text-left"
            >
              <div className="flex min-w-0 items-center gap-1.5">
                {resumeExpanded ? <ChevronDown className="size-3.5 text-ink-3" /> : <ChevronRight className="size-3.5 text-ink-3" />}
                <span className="truncate text-[12.5px] font-semibold text-ink">{t('hiring.resumeCardTitle', { name: candidate.display_name })}</span>
                {candidate.recommended_model_id && (
                  <Badge variant="neutral">{candidate.recommended_model_id}</Badge>
                )}
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Badge variant="line">Skills: {(candidate.recommended_skills ?? []).length}</Badge>
                <Badge variant="line">MCP: {(candidate.recommended_mcp_servers ?? []).length}</Badge>
              </div>
            </button>

            {resumeExpanded && (
              <div className="mt-2.5 flex flex-col gap-2 border-t border-line-soft/70 pt-2.5 text-[12px] text-ink-2">
                <p className="leading-relaxed">{candidate.work_soul_summary}</p>
                {prestudyDisplaySummary && (
                  <p
                    data-hiring-prestudy-summary
                    className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-3"
                  >
                    {prestudyDisplaySummary}
                  </p>
                )}
                <p className="flex items-center gap-1.5 text-[11px] text-ink-3">
                  <Info className="size-3 shrink-0" aria-hidden="true" />
                  <span>{t('persona.honestNotice')}</span>
                </p>
              </div>
            )}
          </section>

          {/* Interview transcript */}
          <div className="flex flex-col gap-2.5" data-slot="hiring-interview-timeline">
            {turns.map((msg) => {
              const isUser = msg.role === 'user'
              return (
                <div
                  key={msg.turn_id}
                  data-interview-msg={msg.role}
                  className={[
                    'rounded-[var(--r-card)] px-3.5 py-2.5 text-[13.5px] leading-relaxed',
                    isUser
                      ? 'ml-auto max-w-[85%] bg-hover-2 text-ink'
                      : 'bg-surface text-ink shadow-[var(--shadow-card)] ring-1 ring-line-soft',
                  ].join(' ')}
                >
                  <div className="whitespace-pre-wrap">{msg.text}</div>
                  {msg.interrupted && (
                    <span className="mt-1 inline-block text-[11px] text-ink-3">
                      {t('hiring.interruptedTag')}
                    </span>
                  )}
                </div>
              )
            })}
            {streamingText && (
              <div
                data-interview-streaming
                className="rounded-[var(--r-card)] bg-surface px-3.5 py-2.5 text-[13.5px] leading-relaxed text-ink shadow-[var(--shadow-card)] ring-1 ring-line-soft"
              >
                {streamingText}
              </div>
            )}
            <div ref={timelineEndRef} />
          </div>
        </div>
      </div>

      {/* Bottom dual-mode interview composer */}
      <div className="shrink-0 border-t border-line-soft bg-page px-5 py-3">
        <div className="mx-auto flex w-full max-w-[var(--col-w,720px)] flex-col gap-2">
          <VoiceInterviewBar
            speakReply={speakReply}
            onToggleSpeakReply={setSpeakReply}
            onFocusComposer={() => composerRef.current?.focus()}
          />
          <div className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-card)] ring-1 ring-line">
            <textarea
              ref={composerRef}
              rows={2}
              data-hiring-interview-input
              disabled={turnCapReached}
              value={composerDraft}
              onChange={(e) => onComposerDraftChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.shiftKey && !isComposingEvent(e)) {
                  e.preventDefault()
                  handleSend()
                }
              }}
              placeholder={turnCapReached ? t('hiring.turnCapReached') : t('hiring.interviewPlaceholder')}
              aria-label={t('hiring.interviewPlaceholder')}
              className="w-full resize-none border-0 bg-transparent text-[13.5px] leading-relaxed text-ink outline-none placeholder:text-ink-3"
            />
            <VoiceDictationControl
              id="hiring-interview-composer"
              variant="inline-bar"
              slot="bar"
              value={composerDraft}
              onChange={onComposerDraftChange}
              inputRef={composerRef}
              interviewFullDuplex
            />
            <div className="flex items-center justify-between gap-2 border-t border-line-soft/70 pt-1.5">
              <span className="font-mono text-[11px] text-ink-3 tabular-nums">
                {turns.length}/{MAX_HIRING_INTERVIEW_TURNS}
              </span>
              <div className="flex items-center gap-1.5">
                <VoiceDictationControl
                  id="hiring-interview-composer"
                  variant="inline-bar"
                  slot="trigger"
                  value={composerDraft}
                  onChange={onComposerDraftChange}
                  inputRef={composerRef}
                  interviewFullDuplex
                />
                <button
                  type="button"
                  data-hiring-send-turn-btn
                  disabled={!composerDraft.trim() || submitting || turnCapReached}
                  aria-label={t('chat.send')}
                  onClick={handleSend}
                  className="hx-focus hx-press inline-flex size-8 cursor-pointer items-center justify-center rounded-full bg-ink text-page shadow-[var(--shadow-sm)] transition-opacity hover:opacity-90 disabled:cursor-default disabled:opacity-40"
                >
                  <ArrowUp className="size-4" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
