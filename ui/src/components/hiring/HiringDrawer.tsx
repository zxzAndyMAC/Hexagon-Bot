// Wave 3.5 HiringDrawer — Staged AI Virtual Employee Hiring Workspace (<= 300L).
// Composes Drafting, PreStudying, Interviewing, PeerReviewPanel, OfferConfirmCard, Offered state,
// and Boundary #8 34px resume banner + AlertDialog discard confirmation (Cancel focused first).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowRight, CheckCircle2 } from 'lucide-react'
import type { PersonaOverlay } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isHiringDraftUnfinished, normalizePersonaOverlay } from '@/lib/hiringHelpers'
import { customAvatarKey } from '@/lib/customAvatars'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'
import type { HiringEntryContext } from '@/stores/hiringSliceTypes'
import { HIRING_NO_PROJECT, HIRING_STANDALONE_BOT, HiringDraftStage } from './HiringDraftStage'
import { HiringConflictGate } from './HiringConflictGate'
import { PreStudyCard } from './PreStudyCard'
import { CandidateInterviewStage } from './CandidateInterviewStage'
import { PeerReviewPanel } from './PeerReviewPanel'
import { OfferConfirmCard, type OfferConfirmPayload } from './OfferConfirmCard'

export function HiringDrawer() {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const projects = useAppStore((s) => s.projects)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)

  const hiringSession = useAppStore((s) => s.hiringSession)
  const hiringSubmitting = useAppStore((s) => s.hiringSubmitting)
  const hiringError = useAppStore((s) => s.hiringError)
  const hiringPreStudyStep = useAppStore((s) => s.hiringPreStudyStep)
  const hiringStreamingText = useAppStore((s) => s.hiringStreamingText)
  const hiringPeerReviewOpen = useAppStore((s) => s.hiringPeerReviewOpen)
  const hiringPeerReviewLoading = useAppStore((s) => s.hiringPeerReviewLoading)
  const hiringDraftBannerDismissed = useAppStore((s) => s.hiringDraftBannerDismissed)
  const hiringLastOfferedBot = useAppStore((s) => s.hiringLastOfferedBot)
  const hiringEntryContext = useAppStore((s) => s.hiringEntryContext)

  const refreshActiveHiringSession = useAppStore((s) => s.refreshActiveHiringSession)
  const refreshSpeechConfig = useAppStore((s) => s.refreshSpeechConfig)
  const clearHiringEntryContext = useAppStore((s) => s.clearHiringEntryContext)
  const clearHiringLastOfferedBot = useAppStore((s) => s.clearHiringLastOfferedBot)
  const dismissHiringDraftBanner = useAppStore((s) => s.dismissHiringDraftBanner)
  const startHiringSession = useAppStore((s) => s.startHiringSession)
  const replaceHiringSession = useAppStore((s) => s.replaceHiringSession)
  const sendHiringInterviewTurn = useAppStore((s) => s.sendHiringInterviewTurn)
  const swapHiringCandidate = useAppStore((s) => s.swapHiringCandidate)
  const requestHiringPeerReview = useAppStore((s) => s.requestHiringPeerReview)
  const extendHiringOffer = useAppStore((s) => s.extendHiringOffer)
  const cancelHiringSession = useAppStore((s) => s.cancelHiringSession)
  const setHiringPeerReviewOpen = useAppStore((s) => s.setHiringPeerReviewOpen)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const setCustomAvatar = useAppStore((s) => s.setCustomAvatar)

  const [refreshSettled, setRefreshSettled] = useState(false)
  const [pendingConflictCtx, setPendingConflictCtx] = useState<HiringEntryContext | null>(() =>
    hiringEntryContext?.roleIntent?.trim() ? hiringEntryContext : null,
  )

  useEffect(() => {
    let active = true
    void refreshActiveHiringSession()
      .then((session) => {
        if (!active) return
        if (!session || !isHiringDraftUnfinished(session.state)) {
          setPendingConflictCtx(null)
        }
      })
      .finally(() => {
        if (active) setRefreshSettled(true)
      })
    void refreshSpeechConfig()
    return () => {
      active = false
    }
  }, [refreshActiveHiringSession, refreshSpeechConfig])

  // Stop any live background TTS playback when navigating away from HiringDrawer,
  // while preserving the unfinished hiring draft (sidebar 6px dot + resume banner remain intact).
  useEffect(() => {
    return () => {
      const st = useAppStore.getState()
      if (st.hiringLastOfferedBot) {
        st.clearHiringLastOfferedBot()
      }
      const tts = st.hiringTtsState
      if (
        tts.speaking ||
        tts.phase === 'playing' ||
        tts.phase === 'synthesizing' ||
        tts.phase === 'fallback_local'
      ) {
        void st.triggerHiringBargeIn()
      }
    }
  }, [])

  const activeSessionWorkspaceId = useMemo(() => {
    const sess = sessions.find((s) => s.session_id === activeSessionId)
    return sess && sess.workspace.kind !== 'unbound' ? sess.workspace.scope_id : null
  }, [sessions, activeSessionId])

  const workspaceOptions = useMemo(() => {
    const seen = new Set<string>()
    const list: { value: string; label: string }[] = []
    for (const ws of boundWorkspaces) {
      if (seen.has(ws.scope_id)) continue
      seen.add(ws.scope_id)
      list.push({ value: ws.scope_id, label: ws.display_name })
    }
    for (const p of projects) {
      if (p.archived || p.workspace.kind === 'unbound') continue
      const scopeId = p.workspace.scope_id
      if (seen.has(scopeId)) continue
      seen.add(scopeId)
      list.push({ value: scopeId, label: p.display_name })
    }
    return list
  }, [boundWorkspaces, projects])

  const [roleIntent, setRoleIntent] = useState(hiringEntryContext?.roleIntent ?? '')
  const [selectedWorkspaceId, setSelectedWorkspaceId] = useState<string>(
    hiringEntryContext?.workspaceScopeId ?? activeSessionWorkspaceId ?? HIRING_NO_PROJECT,
  )
  const [selectedGroupId, setSelectedGroupId] = useState<string>(
    hiringEntryContext?.targetGroupId ?? HIRING_STANDALONE_BOT,
  )
  const [appliedEntryCtx, setAppliedEntryCtx] = useState(hiringEntryContext)
  const [composerDraft, setComposerDraft] = useState('')
  const [interviewPersonaByCandidate, setInterviewPersonaByCandidate] = useState<Record<string, PersonaOverlay>>({})
  const [offerOpen, setOfferOpen] = useState(false)
  const [discardOpen, setDiscardOpen] = useState(false)
  const [resumedActive, setResumedActive] = useState(false)
  const cancelDiscardBtnRef = useRef<HTMLButtonElement | null>(null)

  if (hiringEntryContext && hiringEntryContext !== appliedEntryCtx) {
    setAppliedEntryCtx(hiringEntryContext)
    if (hiringEntryContext.roleIntent?.trim()) {
      setRoleIntent(hiringEntryContext.roleIntent)
      setPendingConflictCtx(hiringEntryContext)
      setResumedActive(false)
    }
    if (hiringEntryContext.workspaceScopeId !== undefined) {
      setSelectedWorkspaceId(hiringEntryContext.workspaceScopeId ?? HIRING_NO_PROJECT)
    }
    if (hiringEntryContext.targetGroupId !== undefined) {
      setSelectedGroupId(hiringEntryContext.targetGroupId ?? HIRING_STANDALONE_BOT)
    }
  }

  useEffect(() => {
    if (hiringEntryContext) {
      clearHiringEntryContext()
    }
  }, [hiringEntryContext, clearHiringEntryContext])

  useEffect(() => {
    if (discardOpen) {
      window.requestAnimationFrame(() => cancelDiscardBtnRef.current?.focus())
    }
  }, [discardOpen])

  const hasReadyHttpProvider = backends.some(
    (b) => b.kind === 'direct_llm' && b.ui_status.primary === 'ready',
  )
  const hasReadyNativeCli = backends.some(
    (b) => b.kind !== 'direct_llm' && b.ui_status.primary === 'ready',
  )
  const isNativeCliOnly = !hasReadyHttpProvider && hasReadyNativeCli
  const hasReadyEngine = hasReadyHttpProvider || hasReadyNativeCli
  const hasUnfinishedDraft = Boolean(hiringSession && isHiringDraftUnfinished(hiringSession.state))
  const hasPendingNewIntent = Boolean(pendingConflictCtx?.roleIntent?.trim())
  const awaitingHydrationForConflict = hasPendingNewIntent && !hasUnfinishedDraft && !refreshSettled
  const showConflictGate = hasPendingNewIntent && hasUnfinishedDraft
  const showResumeBanner =
    hasUnfinishedDraft && !hiringDraftBannerDismissed && !resumedActive && !showConflictGate && !awaitingHydrationForConflict

  const eligibleVeterans = useMemo(() => {
    const gid = hiringSession?.target_group_id ?? (selectedGroupId === HIRING_STANDALONE_BOT ? null : selectedGroupId)
    if (!gid) return []
    const grp = groups.find((g) => g.group_id === gid)
    return grp ? grp.member_bot_ids.filter((id) => bots.some((b) => b.bot_id === id)) : []
  }, [hiringSession?.target_group_id, selectedGroupId, groups, bots])

  const activeCandidate = hiringSession?.current_candidate ?? null
  const activeCandidateId = activeCandidate?.candidate_id ?? null
  const [prevCandidateId, setPrevCandidateId] = useState<string | null>(activeCandidateId)
  if (activeCandidateId !== prevCandidateId) {
    setPrevCandidateId(activeCandidateId)
    if (composerDraft) setComposerDraft('')
  }
  const effectivePersona = useMemo(
    () =>
      activeCandidate
        ? (interviewPersonaByCandidate[activeCandidate.candidate_id] ??
          normalizePersonaOverlay(activeCandidate.persona))
        : normalizePersonaOverlay(null),
    [activeCandidate, interviewPersonaByCandidate],
  )

  const handleStart = async () => {
    if (!hasReadyEngine || !roleIntent.trim() || hiringSubmitting) return
    const nextIntent = roleIntent.trim()
    const nextWorkspace = selectedWorkspaceId === HIRING_NO_PROJECT ? null : selectedWorkspaceId
    const nextGroup = selectedGroupId === HIRING_STANDALONE_BOT ? null : selectedGroupId
    if (hasUnfinishedDraft) {
      setPendingConflictCtx({
        roleIntent: nextIntent,
        workspaceScopeId: nextWorkspace,
        targetGroupId: nextGroup,
        source: 'manual',
      })
      return
    }
    setInterviewPersonaByCandidate({})
    setResumedActive(true)
    const started = await startHiringSession({
      roleIntent: nextIntent,
      workspaceScopeId: nextWorkspace,
      targetGroupId: nextGroup,
    })
    if (!started) {
      const latest = useAppStore.getState().hiringSession
      if (latest && isHiringDraftUnfinished(latest.state)) {
        setResumedActive(false)
        setPendingConflictCtx({
          roleIntent: nextIntent,
          workspaceScopeId: nextWorkspace,
          targetGroupId: nextGroup,
          source: 'manual',
        })
      }
    }
  }

  const handleConflictContinue = () => {
    setPendingConflictCtx(null)
    setResumedActive(true)
    dismissHiringDraftBanner()
  }

  const handleConflictReplace = async () => {
    if (!pendingConflictCtx?.roleIntent?.trim() || hiringSubmitting) return
    const next = await replaceHiringSession({
      roleIntent: pendingConflictCtx.roleIntent.trim(),
      workspaceScopeId: pendingConflictCtx.workspaceScopeId ?? null,
      targetGroupId: pendingConflictCtx.targetGroupId ?? null,
    })
    if (next) {
      setPendingConflictCtx(null)
      setInterviewPersonaByCandidate({})
      setResumedActive(true)
    }
  }

  const handleConflictCancel = () => {
    setPendingConflictCtx(null)
    setActiveView('chat')
  }

  const handleProceedFromPreStudy = async () => {
    await refreshActiveHiringSession()
  }

  const handleSkipPreStudy = async () => {
    const intent = hiringSession?.role_intent || roleIntent.trim()
    if (!intent) return
    const targetGroupId =
      hiringSession?.target_group_id ?? (selectedGroupId === HIRING_STANDALONE_BOT ? null : selectedGroupId)
    if (hiringSession && hiringSession.state === 'pre_studying') {
      const closed = await cancelHiringSession('user_cancelled')
      if (!closed) return
    }
    setInterviewPersonaByCandidate({})
    setResumedActive(true)
    await startHiringSession({
      roleIntent: intent,
      workspaceScopeId: null,
      targetGroupId,
    })
  }

  const handleConfirmOffer = async (payload: OfferConfirmPayload) => {
    const bot = await extendHiringOffer({
      displayName: payload.displayName,
      workSoulOverride: payload.workSoulOverride,
      persona: payload.persona,
      targetGroupId: payload.targetGroupId,
      fallbackChainId: payload.fallbackChainId,
      capabilityOverrides: payload.capabilityOverrides,
      importInterviewSummary: payload.importInterviewSummary,
    })
    if (bot) {
      if (payload.customAvatar) setCustomAvatar(customAvatarKey('bot', bot.bot_id), payload.customAvatar)
      setInterviewPersonaByCandidate({})
      setOfferOpen(false)
    }
  }

  const showActiveStage = Boolean(
    hiringSession && (resumedActive || hiringDraftBannerDismissed) && !showConflictGate && !awaitingHydrationForConflict,
  )

  return (
    <section
      data-slot="hiring-drawer"
      aria-label={t('hiring.viewTitle')}
      className="relative flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-[var(--app-main)]"
    >
      {showResumeBanner && hiringSession && (
        <div
          role="region"
          aria-label={t('hiring.resumeBannerAria')}
          data-slot="hiring-resume-banner"
          className="flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line bg-inset px-4 text-[12px] text-ink"
        >
          <span className="min-w-0 truncate">
            {t('hiring.resumeBannerText', {
              name: hiringSession.current_candidate?.display_name ?? hiringSession.role_intent.slice(0, 32),
            })}
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button size="xs" variant="ink" data-hiring-resume-continue onClick={() => { setResumedActive(true); dismissHiringDraftBanner() }}>
              {t('hiring.resumeContinueBtn')}
            </Button>
            <Button size="xs" variant="ghost" data-hiring-resume-discard onClick={() => setDiscardOpen(true)}>
              {t('hiring.resumeDiscardBtn')}
            </Button>
          </div>
        </div>
      )}

      {awaitingHydrationForConflict ? (
        <div
          role="status"
          data-slot="hiring-conflict-hydrating"
          className="flex flex-1 items-center justify-center p-6 text-[12.5px] text-ink-2"
        >
          <Spinner size={18} />
        </div>
      ) : showConflictGate && hiringSession && pendingConflictCtx ? (
        <HiringConflictGate
          existingSession={hiringSession}
          incoming={pendingConflictCtx}
          submitting={hiringSubmitting}
          error={hiringError}
          onContinue={handleConflictContinue}
          onReplace={() => void handleConflictReplace()}
          onCancel={handleConflictCancel}
        />
      ) : !hiringSession && hiringLastOfferedBot ? (
        <div className="flex flex-1 items-center justify-center p-6">
          <div data-slot="hiring-offered-card" className="flex w-full max-w-[480px] flex-col items-center gap-3 rounded-[var(--r-card)] bg-surface p-6 text-center shadow-[var(--shadow-card)] ring-1 ring-line-soft">
            <CheckCircle2 className="size-8 text-green-ink" />
            <h2 className="text-[16px] font-semibold text-ink">{t('hiring.offeredSuccessTitle', { name: hiringLastOfferedBot.display_name })}</h2>
            <p className="text-[12.5px] text-ink-2">{t('hiring.offeredSuccessDesc')}</p>
            <div className="mt-2 flex flex-wrap items-center justify-center gap-2">
              <Button
                size="sm"
                variant="ink"
                data-hiring-chat-new-bot
                onClick={async () => {
                  await createNewSession({ kind: 'direct_bot', bot_id: hiringLastOfferedBot.bot_id }, { kind: 'unbound' }, hiringLastOfferedBot.display_name)
                  setActiveView('chat')
                }}
              >
                <span>{t('hiring.startChatWithBotBtn')}</span>
                <ArrowRight className="size-3.5" />
              </Button>
              <Button
                size="sm"
                variant="default"
                data-hiring-continue-btn
                onClick={() => {
                  clearHiringLastOfferedBot()
                  setRoleIntent('')
                }}
              >
                {t('hiring.continueHiringBtn')}
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setActiveView('bots')}>{t('hiring.viewInBotsBtn')}</Button>
            </div>
          </div>
        </div>
      ) : showActiveStage && hiringSession?.state === 'pre_studying' ? (
        <div className="flex flex-1 items-center justify-center p-6">
          <PreStudyCard
            status={hiringSession.prestudy_status}
            stepLabel={hiringPreStudyStep}
            summary={hiringSession.prestudy_summary ?? null}
            busy={hiringSubmitting}
            onSkip={() => void handleSkipPreStudy()}
            onProceed={() => void handleProceedFromPreStudy()}
            onCancel={() => void cancelHiringSession('user_cancelled')}
            onReauthorize={() => void pickAndBindWorkspace(null, { registerOnly: true })}
          />
        </div>
      ) : showActiveStage && hiringSession && hiringSession.current_candidate ? (
        <CandidateInterviewStage
          session={hiringSession}
          effectivePersona={effectivePersona}
          isNativeCliOnly={isNativeCliOnly}
          onOpenProvidersSettings={() => openSettingsOnTab('providers')}
          onInterviewPersonaChange={(next) => {
            const cid = hiringSession.current_candidate?.candidate_id
            if (!cid) return
            setInterviewPersonaByCandidate((prev) => ({ ...prev, [cid]: normalizePersonaOverlay(next) }))
          }}
          streamingText={hiringStreamingText}
          submitting={hiringSubmitting}
          hiringError={hiringError}
          hasEligibleVeterans={eligibleVeterans.length > 0}
          composerDraft={composerDraft}
          onComposerDraftChange={setComposerDraft}
          onSendTurn={(text, speakReply) => void sendHiringInterviewTurn({ text, speakReply })}
          onSwapCandidate={(tags, note) => {
            setComposerDraft('')
            void swapHiringCandidate({ negativeTags: tags, note })
          }}
          onOpenPeerReview={() => {
            if (!hiringSubmitting) setHiringPeerReviewOpen(true)
          }}
          onOpenOffer={() => {
            if (!hiringSubmitting) setOfferOpen(true)
          }}
          onRequestExit={() => setDiscardOpen(true)}
        />
      ) : (
        <HiringDraftStage
          hasReadyEngine={hasReadyEngine}
          isNativeCliOnly={isNativeCliOnly}
          onOpenProvidersSettings={() => openSettingsOnTab('providers')}
          workspaceOptions={workspaceOptions}
          groups={groups}
          roleIntent={roleIntent}
          selectedWorkspaceId={selectedWorkspaceId}
          selectedGroupId={selectedGroupId}
          submitting={hiringSubmitting}
          onRoleIntentChange={setRoleIntent}
          onWorkspaceChange={setSelectedWorkspaceId}
          onGroupChange={setSelectedGroupId}
          onGoToEngines={() => setActiveView('usage')}
          onAddProject={() => void pickAndBindWorkspace(null, { registerOnly: true })}
          onStart={() => void handleStart()}
        />
      )}

      <PeerReviewPanel
        open={hiringPeerReviewOpen}
        groups={groups}
        bots={bots}
        defaultGroupId={hiringSession?.target_group_id ?? null}
        reviews={hiringSession?.peer_reviews ?? []}
        loading={hiringPeerReviewLoading}
        onClose={() => setHiringPeerReviewOpen(false)}
        onRequestReview={(reviewerBotIds) => void requestHiringPeerReview({ reviewerBotIds })}
        onInsertFollowUp={(q) => { setComposerDraft((prev) => (prev ? `${prev}\n${q}` : q)); setHiringPeerReviewOpen(false) }}
      />

      {hiringSession?.current_candidate && (
        <OfferConfirmCard
          open={offerOpen}
          candidate={hiringSession.current_candidate}
          initialPersona={effectivePersona}
          groups={groups}
          fallbackChains={fallbackChains}
          defaultGroupId={hiringSession.target_group_id ?? null}
          submitting={hiringSubmitting}
          onOpenChange={setOfferOpen}
          onConfirm={(payload) => void handleConfirmOffer(payload)}
        />
      )}

      <AlertDialog open={discardOpen} onOpenChange={setDiscardOpen}>
        <AlertDialogContent data-slot="hiring-discard-dialog">
          <AlertDialogHeader>
            <AlertDialogTitle>{t('hiring.discardTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('hiring.discardDesc')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel ref={cancelDiscardBtnRef} data-hiring-discard-cancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction data-hiring-discard-confirm onClick={() => { setDiscardOpen(false); setResumedActive(false); setInterviewPersonaByCandidate({}); void cancelHiringSession('user_cancelled') }}>
              {t('hiring.discardConfirmBtn')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
