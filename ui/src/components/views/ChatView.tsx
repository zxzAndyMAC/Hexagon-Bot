// View 1: Instant Chat / Multi-Pane Workspace Shell (D40 <= 450 lines; P0-1 / P0-2 / P0-6 / P1-2 / P1-4).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentBackendStatus, BotId, FallbackSlot, MidTurnSwitchPolicy, TimelineEntry } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { findLastUserIndexInActiveEpoch } from '@/stores/sessionEpochSlice'
import { pickPreferredDefaultBot, formatBotDisplayNameForUi } from '@/stores/streamDeltaCoalescer'
import { paneCountForLayout } from '@/stores/splitPaneSlice'
import { toastError, toastInfo } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import {
  collectFromDataTransferSnapshot,
  collectFromFileList,
  collectFromFolderFileList,
  processIncomingAttachments,
  snapshotDataTransfer,
  type IncomingAttachmentCandidate,
} from '@/lib/attachments'
import { collectTrustedWorkspaces, makeDemoWorkspaceFromPath } from '@/lib/workspaceScope'
import { resolveAuthoritativeDefaultEffort, toDaemonWireEffort } from '@/lib/vendorReasoning'
import { getBotReasoningPref, resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import { rollbackBotChainMutation, saveBotFallbackSlots } from '@/lib/botRoutePersistence'
import { dedupeFallbackSlots } from '@/lib/fallbackSlotHelpers'
import { resolveEffectivePermissionMode } from '@/lib/effectivePermission'
import { hasPersistedLiveTurnFinalEntry, isInterruptedAssistant } from '@/lib/timelineEntryFlags'
import { isSessionActivelyRunning } from '@/lib/runningTurnTruth'
import {
  hasModifiedWorkspaceFailure,
  isInlineSessionErrorVisibleInChat,
  isNonRetryableErrorCode,
  isStructuredSystemNoticeError,
  parseStructuredChatError,
  type StructuredErrorActionKind,
} from '@/lib/formatProtocolError'
import { isMac } from '@/keymap'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { useStickToBottom } from '@/hooks/useStickToBottom'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { PixelGrid } from '@/components/ui/spinner'
import { isBackendReady, isDemoBackend, isDemoBackendId } from '@/components/ui/routeCascaderHelpers'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { ChatMessageList, type LiveTurnViewModel } from '@/components/chat/ChatMessageList'
import { ChatWelcomeState } from '@/components/chat/ChatWelcomeState'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { ScrollToBottomPill } from '@/components/chat/ScrollToBottomPill'
import { SplitChatPane } from '@/components/chat/SplitChatPane'
import { ProposedPlanCard } from '@/components/chat/ProposedPlanCard'
import { AskQuestionWizardCard } from '@/components/chat/AskQuestionWizardCard'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { VerifyPulseCard } from '@/components/chat/VerifyPulseCard'
import { AccountSwitchCostModal } from '@/components/chat/AccountSwitchCostModal'
import { HiringSuggestionCard } from '@/components/hiring/HiringSuggestionCard'
import { EMPTY_ASK_WIZARD_IDS } from '@/stores/askCollabSlice'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
export { AttachmentCard } from '@/components/chat/ChatMessageParts'

type ComposerPopover = 'target' | 'workspace' | 'backend' | null
const UNBOUND_WORKSPACE = { kind: 'unbound' as const }

function foldMarkdownLinksForExcerpt(text: string): string {
  return text.replace(
    /!?\[([^\]]+)\]\((?:<[^>\r\n]+>|(?:[^()\s]|\([^()\s]*\))+)(?:\s+(?:"[^"]*"|'[^']*'))?\)/g,
    '$1',
  )
}

export function ChatView({ macOverride }: { macOverride?: boolean } = {}) {
  const { t } = useTranslation()
  const mac = macOverride ?? isMac

  const clientMode = useAppStore((s) => s.client.mode)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const boundWorkspacesLoaded = useAppStore((s) => s.boundWorkspacesLoaded)
  const sessions = useAppStore((s) => s.sessions)
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const composerFocusSeq = useAppStore((s) => s.composerFocusSeq)
  const snapshots = useAppStore((s) => s.snapshots)
  const loadingSessionId = useAppStore((s) => s.loadingSessionId)
  const hydrationErrorsBySession = useAppStore((s) => s.hydrationErrorsBySession)
  const retryEntryFullTextHydration = useAppStore((s) => s.retryEntryFullTextHydration)
  const permissionModeBySession = useAppStore((s) => s.permissionModeBySession)
  const globalAutonomyCeiling = useAppStore((s) => s.appSettings.default_autonomy_tier ?? 'l1')
  const liveTurns = useAppStore((s) => s.liveTurns)
  const liveTurnsBySession = useAppStore((s) => s.liveTurnsBySession)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const sessionErrors = useAppStore((s) => s.sessionErrors)
  const recoveryQueue = useAppStore((s) => s.recoveryQueue)
  const richAttachmentsBySession = useAppStore((s) => s.richAttachmentsBySession)
  const overrideBackendBySession = useAppStore((s) => s.overrideBackendBySession)
  const activeModelSelectionBySession = useAppStore((s) => s.activeModelSelectionBySession)
  const groupReplyTargetBySession = useAppStore((s) => s.groupReplyTargetBySession)
  const bots = useAppStore((s) => s.bots)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const groups = useAppStore((s) => s.groups)
  const backends = useAppStore((s) => s.backends)

  const addRichAttachments = useAppStore((s) => s.addRichAttachments)
  const bindWorkspace = useAppStore((s) => s.bindWorkspace)
  const submitComposerMessage = useAppStore((s) => s.submitComposerMessage)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const switchEmptySessionTarget = useAppStore((s) => s.switchEmptySessionTarget)
  const switchTurnBackend = useAppStore((s) => s.switchTurnBackend)
  const selectTurnModel = useAppStore((s) => s.selectTurnModel)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setSessionBackendOverride = useAppStore((s) => s.setSessionBackendOverride)
  const setReasoningEffort = useAppStore((s) => s.setReasoningEffort)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const selectSession = useAppStore((s) => s.selectSession)
  const workspacePopoverRequestSeq = useAppStore((s) => s.workspacePopoverRequestSeq)
  const setReplyTo = useAppStore((s) => s.setReplyTo)
  const resolveToolApproval = useAppStore((s) => s.resolveToolApproval)
  const resolvingToolApprovalId = useAppStore((s) => s.resolvingToolApprovalId)
  const pickNativeComposerAttachments = useAppStore((s) => s.pickNativeComposerAttachments)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const highlightedMessageSeq = useAppStore((s) => s.highlightedMessageSeq)
  const startHighlightPulse = useAppStore((s) => s.startHighlightPulse)
  const setSessionDraft = useAppStore((s) => s.setSessionDraft)
  const editAndRegenerate = useAppStore((s) => s.editAndRegenerate)
  const forkSession = useAppStore((s) => s.forkSession)
  const retryLastTurn = useAppStore((s) => s.retryLastTurn)
  const turnDiffBySession = useAppStore((s) => s.turnDiffBySession)
  const loadTurnDiff = useAppStore((s) => s.loadTurnDiff)
  const revertTurnCheckpoint = useAppStore((s) => s.revertTurnCheckpoint)
  const openWorkbenchTab = useAppStore((s) => s.openWorkbenchTab)
  const reviewProposedPlan = useAppStore((s) => s.reviewProposedPlan)
  const openHiringWithContext = useAppStore((s) => s.openHiringWithContext)
  const dismissHiringSuggestion = useAppStore((s) => s.dismissHiringSuggestion)
  const dismissedHiringSuggestionsBySession = useAppStore((s) => s.dismissedHiringSuggestionsBySession)
  const sessionDeepOpPending = useAppStore((s) => s.sessionDeepOpPending)
  const unknownSideEffectInspectReq = useAppStore((s) => s.unknownSideEffectInspectReq)
  const refreshNeedsYou = useAppStore((s) => s.refreshNeedsYou)
  const askWizardsById = useAppStore((s) => s.askWizardsById)
  const sessionAskWizardIds = useAppStore((s) =>
    activeSessionId ? (s.askWizardIdsBySession[activeSessionId] ?? EMPTY_ASK_WIZARD_IDS) : EMPTY_ASK_WIZARD_IDS,
  )

  const splitLayout = useAppStore((s) => s.splitLayout)
  const splitPaneSessionIds = useAppStore((s) => s.splitPaneSessionIds)
  const focusedPaneIndex = useAppStore((s) => s.focusedPaneIndex)
  const setFocusedPaneIndex = useAppStore((s) => s.setFocusedPaneIndex)
  const setSplitPaneSession = useAppStore((s) => s.setSplitPaneSession)
  const closeSplitPane = useAppStore((s) => s.closeSplitPane)

  const avatarHashes = useMemo(
    () => [...bots.map((b) => b.avatar?.hash), ...groups.map((g) => g.avatar?.hash)],
    [bots, groups],
  )
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const [dragOver, setDragOver] = useState(false)
  const [revertingInlineTurn, setRevertingInlineTurn] = useState(false)
  const dragCounterRef = useRef(0)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const folderInputRef = useRef<HTMLInputElement>(null)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const [popoverState, setPopoverState] = useState<{ kind: ComposerPopover; seq: number }>({ kind: null, seq: 0 })
  const openComposerPopover: ComposerPopover =
    workspacePopoverRequestSeq > 0 && popoverState.seq !== workspacePopoverRequestSeq
      ? 'workspace'
      : popoverState.kind
  const openComposerPopoverRef = useRef<ComposerPopover>(null)
  const [forcedExpandedCalls, setForcedExpandedCalls] = useState<Record<string, boolean>>({})
  const [highlightedCallId, setHighlightedCallId] = useState<string | null>(null)
  const [highlightedNotice, setHighlightedNotice] = useState<{ sessionId: string; seq: number } | null>(null)
  const [sendSeq, setSendSeq] = useState(0)
  const [continuingTruncated, setContinuingTruncated] = useState(false)
  const continuingTruncatedRef = useRef(false)
  const highlightTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const backendSelectSeqRef = useRef(0)
  const lastHandledInspectSeqRef = useRef(unknownSideEffectInspectReq?.seq ?? 0)

  useEffect(() => {
    openComposerPopoverRef.current = openComposerPopover
  }, [openComposerPopover])

  const setComposerPopover = useCallback(
    (next: ComposerPopover) => {
      openComposerPopoverRef.current = next
      setPopoverState({ kind: next, seq: workspacePopoverRequestSeq })
    },
    [workspacePopoverRequestSeq],
  )

  const handlePopoverCloseAutoFocus = useCallback((e: Event) => {
    if (openComposerPopoverRef.current !== null) e.preventDefault()
  }, [])

  const snapshot = activeSessionId ? snapshots[activeSessionId] : undefined
  const liveTurn = activeSessionId ? (liveTurns[activeSessionId] as LiveTurnViewModel | undefined) : undefined
  const isSessionRunning = useMemo(
    () =>
      isSessionActivelyRunning(
        { liveTurns, liveTurnsBySession, activeRuns, snapshots },
        activeSessionId,
      ),
    [liveTurns, liveTurnsBySession, activeRuns, snapshots, activeSessionId],
  )
  const rawInlineError = activeSessionId ? sessionErrors[activeSessionId] ?? null : null
  const richAttachments = useMemo(
    () => (activeSessionId ? richAttachmentsBySession[activeSessionId] ?? [] : []),
    [activeSessionId, richAttachmentsBySession],
  )
  const backendOverride = activeSessionId ? overrideBackendBySession[activeSessionId] : null

  const entries: TimelineEntry[] = useMemo(() => snapshot?.entries ?? [], [snapshot?.entries])
  const proposedPlans = useMemo(() => snapshot?.proposed_plans ?? [], [snapshot?.proposed_plans])
  const visibleLiveTurn = useMemo(
    () => (liveTurn && !hasPersistedLiveTurnFinalEntry(entries, liveTurn) ? liveTurn : undefined),
    [entries, liveTurn],
  )
  const completedAssistantTurnIds = useMemo(() => {
    const ids = new Set<string>()
    for (const e of entries) {
      if (e.kind.kind === 'assistant_message' && e.kind.turn_id) {
        ids.add(e.kind.turn_id)
      }
    }
    return ids
  }, [entries])
  const sessionLevelWizards = useMemo(() => {
    if (!activeSessionId) return []
    const isCold = entries.length === 0 && !liveTurn
    const seen = new Set<string>()
    const out = []
    for (const id of sessionAskWizardIds) {
      if (seen.has(id)) continue
      const w = askWizardsById[id]
      if (!w) continue
      const st = w.state ?? 'pending'
      if (st === 'cancelled') continue
      if (!isCold && visibleLiveTurn && w.turn_id === visibleLiveTurn.turn_id) continue
      if (st === 'submitted') {
        if (completedAssistantTurnIds.has(w.turn_id)) continue
      } else if (st !== 'pending' && st !== 'drafted' && st !== 'expired_to_needs_you') {
        continue
      }
      seen.add(id)
      out.push(w)
    }
    out.sort((a, b) => a.created_at_ms - b.created_at_ms)
    return out
  }, [
    activeSessionId,
    entries.length,
    liveTurn,
    sessionAskWizardIds,
    askWizardsById,
    visibleLiveTurn,
    completedAssistantTurnIds,
  ])
  const activeSessionSummary = activeSessionId ? sessions.find((s) => s.session_id === activeSessionId) : undefined
  const activeSummary = snapshot?.summary ?? activeSessionSummary
  const workspace = activeSummary?.workspace ?? UNBOUND_WORKSPACE
  const workspaceScopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
  const workspaceRootPath =
    workspace.kind !== 'unbound' && workspace.display_name.startsWith('/') ? workspace.display_name : null
  const target = activeSummary?.target
  const hasReadyRealEngine = useMemo(
    () =>
      backends.some(
        (b) => !isDemoBackend(b) && (isBackendDispatchReady(b) || isBackendReady(b) || b.ui_status.primary === 'ready'),
      ),
    [backends],
  )
  const rawSummaryTitle = activeSummary?.title?.trim() ?? ''
  const sessionTitle =
    !rawSummaryTitle || (hasReadyRealEngine && /^offline\s+demo$/i.test(rawSummaryTitle))
      ? t('sidebar.newChat')
      : rawSummaryTitle
  const defaultPreferredBot = useMemo(
    () => pickPreferredDefaultBot(bots, fallbackChains, backends),
    [bots, fallbackChains, backends],
  )
  const activeBot = useMemo(
    () =>
      target?.kind === 'direct_bot'
        ? bots.find((b) => b.bot_id === target.bot_id) ?? null
        : !target
          ? defaultPreferredBot
          : null,
    [target, bots, defaultPreferredBot],
  )
  const activeGroup = useMemo(
    () => (target?.kind === 'group_chat' ? groups.find((g) => g.group_id === target.group_id) ?? null : null),
    [target, groups],
  )
  const activeGroupMembers = useMemo(
    () =>
      activeGroup
        ? activeGroup.member_bot_ids
            .map((id) => bots.find((b) => b.bot_id === id))
            .filter((b): b is NonNullable<typeof b> => Boolean(b))
        : [],
    [activeGroup, bots],
  )
  const groupReplyTarget = useMemo(
    () => (activeSessionId ? groupReplyTargetBySession[activeSessionId] : undefined) ?? { mode: 'smart' as const },
    [activeSessionId, groupReplyTargetBySession],
  )
  const focusedGroupBot = useMemo(() => {
    if (!activeGroup) return null
    if (liveTurn) {
      return bots.find((b) => b.bot_id === liveTurn.bot_id) ?? null
    }
    if (groupReplyTarget.mode === 'bot') {
      return activeGroupMembers.find((b) => b.bot_id === groupReplyTarget.botId) ?? null
    }
    if (activeGroupMembers.length === 1) {
      return activeGroupMembers[0]
    }
    return null
  }, [activeGroup, liveTurn, bots, groupReplyTarget, activeGroupMembers])
  const isTauriMode = clientMode === 'tauri'
  const isSessionLoading = Boolean(activeSessionId && !snapshot && loadingSessionId === activeSessionId)
  const isColdStart = entries.length === 0 && !liveTurn && !isSessionLoading
  const workspaceBound = workspace.kind !== 'unbound'
  const requestedPermissionMode =
    activeSummary?.permission_mode ??
    (activeSessionId ? permissionModeBySession[activeSessionId] : undefined) ??
    'controlled_approval'
  const isReadOnlyBotSession = Boolean(!activeGroup && activeBot?.tool_permissions.kind === 'read_only')
  const effectivePermissionMode = useMemo(
    () =>
      resolveEffectivePermissionMode({
        requestedMode: requestedPermissionMode,
        globalCeiling: globalAutonomyCeiling,
        sessionId: activeSessionId,
        readOnlyBot: isReadOnlyBotSession,
        sessions,
        archivedSessions,
        snapshots,
        permissionModeBySession,
      }).effectiveMode,
    [
      requestedPermissionMode,
      globalAutonomyCeiling,
      activeSessionId,
      isReadOnlyBotSession,
      sessions,
      archivedSessions,
      snapshots,
      permissionModeBySession,
    ],
  )
  const sessionHydrationErrors = activeSessionId ? hydrationErrorsBySession[activeSessionId] : undefined
  const handleRetryFullTextHydration = useCallback(
    (seq: number) =>
      activeSessionId ? retryEntryFullTextHydration(activeSessionId, seq) : Promise.resolve(false),
    [activeSessionId, retryEntryFullTextHydration],
  )
  const isSessionArchived = Boolean(activeSummary?.archived)
  const hasUnansweredLastUser = useMemo(() => {
    if (snapshot?.truncated === true) return false
    if (entries.length > 0 && snapshot && snapshot.head_seq > entries[entries.length - 1].seq) {
      return false
    }
    const lastUserIdx = findLastUserIndexInActiveEpoch(entries)
    if (lastUserIdx < 0) return false
    return !entries
      .slice(lastUserIdx + 1)
      .some((e) => e.kind.kind === 'assistant_message' && !isInterruptedAssistant(e.kind))
  }, [entries, snapshot])
  const hasUnresolvedRecoveryForSession = Boolean(
    activeSessionId &&
      recoveryQueue?.entries.some(
        (c) =>
          c.session_id === activeSessionId &&
          c.status !== 'completed' &&
          c.status !== 'cancelled' &&
          c.disposition.kind !== 'terminal',
      ),
  )
  const isResolvedUnknownInlineError =
    rawInlineError?.error.code === 'unknown_side_effect_in_flight' &&
    recoveryQueue !== null &&
    !hasUnresolvedRecoveryForSession
  const inlineError = isInlineSessionErrorVisibleInChat({
    activeSessionError: rawInlineError,
    entries,
    snapshotTruncated: snapshot?.truncated === true,
    snapshotHeadSeq: snapshot?.head_seq ?? null,
    isResolvedUnknownSideEffect: isResolvedUnknownInlineError,
  })
    ? rawInlineError
    : null
  const inlineErrorModel = useMemo(
    () =>
      inlineError
        ? parseStructuredChatError({
            code: inlineError.error.code,
            message: inlineError.error.message,
            details: inlineError.error.details,
            recovery_action: inlineError.error.recovery_action,
            backends,
            effectivePermissionMode,
            workspaceBound,
          })
        : null,
    [inlineError, backends, effectivePermissionMode, workspaceBound],
  )
  const isPreSendRejection = Boolean(
    inlineError && !inlineError.turn_id && isNonRetryableErrorCode(inlineError.error.code),
  )
  const isTurnFailureError = Boolean(
    inlineError && !isPreSendRejection && (Boolean(inlineError.turn_id) || hasUnansweredLastUser),
  )
  const hasModifiedWorkspaceTrailingNotice = useMemo(() => {
    const lastUserIdx = findLastUserIndexInActiveEpoch(entries)
    if (lastUserIdx < 0) return false
    return entries.slice(lastUserIdx + 1).some(
      (e) => e.kind.kind === 'system_notice' && hasModifiedWorkspaceFailure(e.kind.message),
    )
  }, [entries])
  const hasModifiedWorkspaceInlineError = Boolean(
    inlineError &&
      (hasModifiedWorkspaceFailure(inlineError.error.message) ||
        hasModifiedWorkspaceFailure(inlineError.error.details)),
  )
  const activeTurnDiff = activeSessionId ? (turnDiffBySession[activeSessionId] ?? null) : null
  const inlineRevertTurnId = activeTurnDiff?.checkpoint_available
    ? (activeTurnDiff.turn_id ?? inlineError?.turn_id ?? null)
    : null

  useEffect(() => {
    if (!hasModifiedWorkspaceInlineError || !activeSessionId || activeTurnDiff !== null) return
    void loadTurnDiff(activeSessionId, inlineError?.turn_id ?? null, { silent: true })
  }, [hasModifiedWorkspaceInlineError, activeSessionId, activeTurnDiff, inlineError?.turn_id, loadTurnDiff])
  const canRetryInlineTurn = Boolean(
    inlineError &&
      inlineErrorModel &&
      isTurnFailureError &&
      activeSessionId &&
      !isSessionRunning &&
      !isSessionArchived &&
      !hasModifiedWorkspaceInlineError &&
      !hasModifiedWorkspaceTrailingNotice &&
      !isNonRetryableErrorCode(inlineError.error.code) &&
      (inlineErrorModel.category !== 'generic' || inlineError.error.retryable),
  )
  const canRetryLastTurn =
    Boolean(activeSessionId) &&
    !isSessionRunning &&
    !isSessionArchived &&
    hasUnansweredLastUser &&
    !hasModifiedWorkspaceInlineError &&
    !hasModifiedWorkspaceTrailingNotice
  const highlightedSeq =
    highlightedNotice && highlightedNotice.sessionId === activeSessionId
      ? highlightedNotice.seq
      : highlightedMessageSeq && highlightedMessageSeq.sessionId === activeSessionId
        ? highlightedMessageSeq.seq
        : null

  const {
    scrollRef,
    isAtBottom,
    showScrollButton,
    hasNewContent,
    onScroll,
    onWheel,
    scrollToBottom,
    pinToBottom,
    cancelPin,
    detachForProgrammaticJump,
    syncSettledAnchor,
  } = useStickToBottom(
    [
      activeSessionId,
      sendSeq,
      entries.length,
      isSessionRunning,
      Boolean(liveTurn),
      liveTurn?.text.length ?? 0,
      liveTurn?.reasoning.length ?? 0,
      liveTurn?.tool_receipts.length ?? 0,
    ],
    48,
    activeSessionId,
    highlightedSeq != null,
    Boolean(isSessionRunning && !liveTurn),
  )

  useEffect(() => {
    if (typeof document === 'undefined') return
    if (document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]')) return
    textareaRef.current?.focus()
  }, [activeSessionId, composerFocusSeq])

  useEffect(() => () => { if (highlightTimerRef.current) clearTimeout(highlightTimerRef.current) }, [])

  const trustedWorkspaces = useMemo(
    () => (boundWorkspacesLoaded ? boundWorkspaces : collectTrustedWorkspaces(sessions, snapshots, boundWorkspaces)),
    [boundWorkspacesLoaded, boundWorkspaces, sessions, snapshots],
  )

  const targetName = useMemo(() => {
    if (!target) {
      return defaultPreferredBot
        ? formatBotDisplayNameForUi(defaultPreferredBot, fallbackChains, backends, 'Hexagon')
        : 'Hexagon'
    }
    if (target.kind === 'direct_bot') {
      const bot = bots.find((b) => b.bot_id === target.bot_id)
      return bot
        ? formatBotDisplayNameForUi(bot, fallbackChains, backends, 'Hexagon')
        : target.bot_id
    }
    return groups.find((g) => g.group_id === target.group_id)?.display_name ?? target.group_id
  }, [target, defaultPreferredBot, bots, groups, fallbackChains, backends])

  const rawSessionSelection = activeSessionId ? activeModelSelectionBySession[activeSessionId] ?? null : null
  const effectiveTargetBot = activeGroup ? focusedGroupBot : activeBot
  const sessionSelection =
    rawSessionSelection && (!effectiveTargetBot || rawSessionSelection.bot_id === effectiveTargetBot.bot_id)
      ? rawSessionSelection
      : null
  const activeBotChain = useMemo(
    () =>
      effectiveTargetBot
        ? fallbackChains.find((c) => c.chain_id === effectiveTargetBot.fallback_chain_id) ?? null
        : null,
    [effectiveTargetBot, fallbackChains],
  )
  const effectiveBotRoute = useMemo(
    () =>
      effectiveTargetBot && activeBotChain && activeBotChain.slots.length > 0
        ? resolveEffectiveBotRoute(effectiveTargetBot, fallbackChains, backends)
        : null,
    [effectiveTargetBot, activeBotChain, fallbackChains, backends],
  )

  const { activeBackend, activeModel } = useMemo(() => {
    const firstReadyReal =
      backends.find((b) => isBackendDispatchReady(b) && !isDemoBackend(b)) ??
      backends.find(isBackendReady) ??
      backends.find((b) => b.ui_status.primary === 'ready' && !isDemoBackend(b)) ??
      backends[0] ??
      null

    const resolvePair = (
      bId: string | null | undefined,
      mId: string | null | undefined,
    ): { activeBackend: AgentBackendStatus | null; activeModel: string } | null => {
      if (!bId) return null
      const found = backends.find((b) => b.backend_id === bId) ?? null
      if (!found) return null
      return {
        activeBackend: found,
        activeModel: mId || found.available_models[0] || 'default',
      }
    }

    return (
      resolvePair(liveTurn?.backend_id, liveTurn?.model_id) ??
      resolvePair(sessionSelection?.next_turn_backend_id, sessionSelection?.next_turn_model_id) ??
      (!activeGroup ? resolvePair(backendOverride?.backend_id, backendOverride?.model_id) : null) ??
      resolvePair(effectiveBotRoute?.backendId, effectiveBotRoute?.modelId) ?? {
        activeBackend: firstReadyReal,
        activeModel: firstReadyReal?.available_models[0] ?? 'default',
      }
    )
  }, [liveTurn, sessionSelection, activeGroup, backendOverride, effectiveBotRoute, backends])
  const backendDisplayName = useCallback(
    (id: string) => backends.find((b) => b.backend_id === id)?.display_name ?? id,
    [backends],
  )
  const resolveBotAvatar = useCallback(
    (botId: string, hash?: string | null) => resolveAvatar('bot', botId, hash),
    [resolveAvatar],
  )

  const observedWorkspacePaths = useMemo(() => {
    if (workspace.kind === 'unbound') return []
    const seen = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'assistant_message') {
        for (const r of entry.kind.tool_receipts) if (r.affected_target) seen.add(r.affected_target)
      } else if (entry.kind.kind === 'user_message') {
        for (const att of entry.kind.attachments) if (att.kind === 'file_ref' && att.display_path) seen.add(att.display_path)
      }
    }
    return [...seen]
  }, [workspace.kind, entries])

  const handleOpenFileInIde = useCallback(
    (relPath: string, line?: number) => {
      if (!activeSessionId || !workspaceScopeId) return
      void openWorkspaceFile(activeSessionId, workspaceScopeId, relPath, line)
    },
    [activeSessionId, workspaceScopeId, openWorkspaceFile],
  )

  const ingestCandidates = useCallback(
    async (candidates: IncomingAttachmentCandidate[]) => {
      if (!activeSessionId || candidates.length === 0) return
      const res = await processIncomingAttachments(candidates, richAttachments, t('attachments.filesUnit'), t('attachments.truncatedLabel'))
      if (res.accepted.length > 0) addRichAttachments(activeSessionId, res.accepted)
      if (res.skipped.length > 0) {
        const textTooLarge = res.skipped.filter((item) => item.reason === 'text_file_too_large')
        if (textTooLarge.length > 0) {
          const first = textTooLarge[0]
          toastError(
            t(
              first.cumulative
                ? 'attachments.textFilesCumulativeTooLargeNotice'
                : 'attachments.textFileTooLargeNotice',
              {
                name: first.name,
                size: formatBytes(first.sizeBytes ?? 0),
                max: '128 KiB',
              },
            ),
          )
        }
        const otherSkippedCount = res.skipped.length - textTooLarge.length
        if (otherSkippedCount > 0) {
          toastInfo(t('attachments.skippedNotice', { count: otherSkippedCount }))
        }
      }
    },
    [activeSessionId, richAttachments, addRichAttachments, t],
  )

  const handleFileInputChange = async (e: React.ChangeEvent<HTMLInputElement>, isFolder = false) => {
    const fileList = e.target.files ? Array.from(e.target.files) : []
    e.target.value = ''
    if (fileList.length === 0) return
    await ingestCandidates(isFolder ? collectFromFolderFileList(fileList) : collectFromFileList(fileList))
  }

  const handleSend = useCallback(
    async (explicitText?: string, mentions: BotId[] = []) => {
      if (!activeSessionId) return
      const outcome = await submitComposerMessage(activeSessionId, { explicitText, mentions })
      if (outcome === 'sent') {
        pinToBottom()
        setSendSeq((n) => n + 1)
        pinToBottom()
      }
    },
    [activeSessionId, submitComposerMessage, pinToBottom],
  )

  const handleContinueTruncatedTurn = useCallback(async () => {
    if (!activeSessionId || liveTurn || isSessionArchived || continuingTruncatedRef.current) return
    continuingTruncatedRef.current = true
    setContinuingTruncated(true)
    try {
      await handleSend(t('chat.structuredErrors.continueTruncatedPrompt'))
    } finally {
      continuingTruncatedRef.current = false
      setContinuingTruncated(false)
    }
  }, [activeSessionId, liveTurn, isSessionArchived, handleSend, t])

  const handlePickStarter = useCallback(
    (chip: string) => {
      if (!activeSessionId) return
      setSessionDraft(activeSessionId, chip)
      textareaRef.current?.focus()
    },
    [activeSessionId, setSessionDraft],
  )

  const handleListReply = useCallback(
    (seq: number, author: string, selectedText?: string | null, fallbackText?: string) => {
      if (!activeSessionId) return
      const excerptSource =
        selectedText?.trim() || foldMarkdownLinksForExcerpt(fallbackText?.trim() || '')
      setReplyTo(activeSessionId, {
        target_session_id: activeSessionId,
        target_seq: seq,
        author_display: author,
        excerpt: excerptSource.slice(0, 120),
      })
      textareaRef.current?.focus()
    },
    [activeSessionId, setReplyTo],
  )

  const handleListRetry = useCallback((prompt: string) => void handleSend(prompt), [handleSend])
  const handleListEditAndRegenerate = useMemo(
    () =>
      activeSessionId
        ? (seq: number, newText: string) => editAndRegenerate({ sessionId: activeSessionId, targetUserSeq: seq, newText })
        : undefined,
    [activeSessionId, editAndRegenerate],
  )
  const handleListForkFromHere = useMemo(
    () => (activeSessionId ? (seq: number) => forkSession(activeSessionId, seq) : undefined),
    [activeSessionId, forkSession],
  )
  const handleListContinueTruncated = useCallback(() => {
    void handleContinueTruncatedTurn()
  }, [handleContinueTruncatedTurn])

  const handleDropFolder = async (e: React.DragEvent) => {
    e.preventDefault()
    dragCounterRef.current = 0
    setDragOver(false)
    // B3 / D04 trust boundary: in real Tauri desktop mode, OS drops run exclusively through native events.
    if (isTauriMode) return
    if (!activeSessionId) return
    const snap = snapshotDataTransfer(e.dataTransfer)
    if (snap.entries.length > 0 || snap.fallbackFiles.length > 0) {
      const candidates = await collectFromDataTransferSnapshot(snap)
      if (candidates.length > 0) { await ingestCandidates(candidates); return }
    }
    const droppedText = e.dataTransfer.getData('text/uri-list') || e.dataTransfer.getData('text/plain') || e.dataTransfer.files?.[0]?.name || ''
    const normalized = droppedText.replace(/^file:\/\//, '').trim()
    if (normalized) await bindWorkspace(activeSessionId, makeDemoWorkspaceFromPath(normalized))
  }

  const inspectUnknownSideEffect = useCallback((turnId?: string) => {
    setActiveView('chat')
    let matchedCallId: string | null = null
    if (turnId) {
      for (const entry of entries) {
        if (entry.kind.kind === 'assistant_message' && entry.kind.turn_id === turnId) {
          const hit = entry.kind.tool_receipts.find((r) => r.status === 'outcome_unknown')
          if (hit) { matchedCallId = hit.call_id; break }
        }
      }
      if (!matchedCallId && liveTurn?.turn_id === turnId) {
        matchedCallId = liveTurn.tool_receipts.find((r) => r.status === 'outcome_unknown')?.call_id ?? null
      }
    }
    if (!matchedCallId) {
      for (let i = entries.length - 1; i >= 0; i -= 1) {
        const k = entries[i].kind
        if (k.kind === 'assistant_message') {
          const hit = k.tool_receipts.find((r) => r.status === 'outcome_unknown')
          if (hit) { matchedCallId = hit.call_id; break }
        }
      }
    }
    if (!matchedCallId && liveTurn) {
      matchedCallId = liveTurn.tool_receipts.find((r) => r.status === 'outcome_unknown')?.call_id ?? null
    }
    const paneRoot: ParentNode = scrollRef.current ?? document
    if (matchedCallId) {
      const targetCallId = matchedCallId
      setHighlightedNotice(null)
      setForcedExpandedCalls((prev) => ({ ...prev, [targetCallId]: true }))
      setHighlightedCallId(targetCallId)
      if (highlightTimerRef.current) clearTimeout(highlightTimerRef.current)
      highlightTimerRef.current = setTimeout(() => setHighlightedCallId((cur) => (cur === targetCallId ? null : cur)), 2400)
      Array.from(paneRoot.querySelectorAll<HTMLElement>('[data-tool-call-id]'))
        .find((el) => el.dataset.toolCallId === targetCallId)
        ?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      return
    }
    const existingUnknownCard = paneRoot.querySelector<HTMLElement>('[data-tool-status="outcome_unknown"]')
    if (existingUnknownCard) {
      existingUnknownCard.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      return
    }
    let matchedNoticeSeq: number | null = null
    for (let i = entries.length - 1; i >= 0; i -= 1) {
      const k = entries[i].kind
      if (k.kind === 'system_notice' && k.code === 'unknown_side_effect_in_flight') {
        matchedNoticeSeq = entries[i].seq
        break
      }
    }
    if (matchedNoticeSeq === null) {
      for (let i = entries.length - 1; i >= 0; i -= 1) {
        const k = entries[i].kind
        if (
          k.kind === 'system_notice' &&
          (k.severity === 'alert' || isStructuredSystemNoticeError(k.code, k.message))
        ) {
          matchedNoticeSeq = entries[i].seq
          break
        }
      }
    }
    if (matchedNoticeSeq !== null && activeSessionId) {
      const noticeEl = paneRoot.querySelector<HTMLElement>(`[data-entry-seq="${matchedNoticeSeq}"]`)
      if (noticeEl) {
        const targetNotice = { sessionId: activeSessionId, seq: matchedNoticeSeq }
        setHighlightedCallId(null)
        setHighlightedNotice(targetNotice)
        if (highlightTimerRef.current) clearTimeout(highlightTimerRef.current)
        highlightTimerRef.current = setTimeout(
          () =>
            setHighlightedNotice((cur) =>
              cur?.sessionId === targetNotice.sessionId && cur.seq === targetNotice.seq ? null : cur,
            ),
          2400,
        )
        noticeEl.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
        return
      }
      const inlineErrEl = paneRoot.querySelector<HTMLElement>('[data-slot="session-inline-error"]')
      if (inlineErrEl) {
        inlineErrEl.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
        return
      }
    }
    toastInfo(t('chat.unknownSideEffectNoCardHint'))
  }, [setActiveView, entries, liveTurn, scrollRef, activeSessionId, t])

  useEffect(() => {
    if (!unknownSideEffectInspectReq || unknownSideEffectInspectReq.sessionId !== activeSessionId) return
    if (unknownSideEffectInspectReq.seq === lastHandledInspectSeqRef.current) return
    lastHandledInspectSeqRef.current = unknownSideEffectInspectReq.seq
    inspectUnknownSideEffect(unknownSideEffectInspectReq.turnId)
  }, [unknownSideEffectInspectReq, activeSessionId, inspectUnknownSideEffect])

  const handleStructuredErrorAction = (kind: StructuredErrorActionKind, turnId?: string) => {
    switch (kind) {
      case 'open_permissions_settings':
        openSettingsOnTab('permissions')
        break
      case 'open_providers_settings':
        openSettingsOnTab('providers')
        break
      case 'open_engines_usage':
        setActiveView('usage')
        break
      case 'bind_workspace':
        setComposerPopover('workspace')
        break
      case 'switch_backend':
        setComposerPopover('backend')
        break
      case 'inspect_unknown_side_effect':
        inspectUnknownSideEffect(turnId)
        break
      case 'open_turn_diff':
        if (activeSessionId) {
          void loadTurnDiff(activeSessionId, turnId ?? inlineError?.turn_id ?? null, { silent: true })
          openWorkbenchTab('diff')
        }
        break
      case 'retry_last_turn':
        if (activeSessionId && canRetryLastTurn) void retryLastTurn(activeSessionId)
        else void handleSend()
        break
      case 'continue_truncated_turn':
        void handleContinueTruncatedTurn()
        break
    }
  }

  const handleTargetPick = (nextTarget: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string }, title: string) => {
    setComposerPopover(null)
    if (isColdStart && activeSessionId) void switchEmptySessionTarget(activeSessionId, nextTarget, title)
    else void createNewSession(nextTarget, workspace, title)
  }

  const handleBackendSelect = async (
    backendId: string,
    modelId: string,
    policy: MidTurnSwitchPolicy,
    effort?: string | null,
  ) => {
    const targetSessionId = activeSessionId
    if (!targetSessionId) return
    const targetSummary =
      sessions.find((s) => s.session_id === targetSessionId) ??
      snapshots[targetSessionId]?.summary
    if (targetSummary?.archived) return
    setComposerPopover(null)

    const stateNow = useAppStore.getState()
    const client = stateNow.client
    const reqSeq = ++backendSelectSeqRef.current
    const isCurrentReq = () =>
      useAppStore.getState().client === client && backendSelectSeqRef.current === reqSeq
    const prevEffort = stateNow.reasoningEffortBySession[targetSessionId] ?? ''
    const prevOverride = stateNow.overrideBackendBySession[targetSessionId] ?? null
    const prevSelection = stateNow.activeModelSelectionBySession[targetSessionId] ?? null
    const isGroupTarget = targetSummary?.target.kind === 'group_chat' || Boolean(activeGroup)
    const explicitGroupBotId = isGroupTarget
      ? (liveTurn?.bot_id ??
          (groupReplyTarget.mode === 'bot'
            ? (activeGroupMembers.find((m) => m.bot_id === groupReplyTarget.botId)?.bot_id ?? null)
            : activeGroupMembers.length === 1
              ? activeGroupMembers[0].bot_id
              : null))
      : null
    if (isGroupTarget && !explicitGroupBotId) return
    const targetBotId = isGroupTarget
      ? explicitGroupBotId!
      : ((targetSummary?.target.kind === 'direct_bot' ? targetSummary.target.bot_id : null) ??
          activeBot?.bot_id ??
          bots[0]?.bot_id ??
          'bot-architect')
    const targetBot = stateNow.bots.find((b) => b.bot_id === targetBotId)
    const prevBotPref = targetBot ? getBotReasoningPref(targetBot.bot_id) : null
    const botChain = targetBot
      ? stateNow.fallbackChains.find((c) => c.chain_id === targetBot.fallback_chain_id)
      : undefined
    const selectedBackend = backends.find((b) => b.backend_id === backendId)
    const selectedModelDesc =
      selectedBackend?.model_descriptors?.find((m) => m.id === modelId) ?? { id: modelId }
    const wireEffort =
      client.mode === 'tauri' ? toDaemonWireEffort(selectedModelDesc, effort) : (effort ?? null)
    const isTargetDemo = selectedBackend
      ? isDemoBackend(selectedBackend)
      : isDemoBackendId(backendId, backends)

    const slot0 = botChain?.slots[0]
    const hasResidualDemoSlots =
      !isTargetDemo &&
      Boolean(botChain?.slots.some((s) => isDemoBackendId(s.backend_id, backends)))
    const slot0EffortMatches = wireEffort
      ? (slot0?.effort ?? null) === wireEffort
      : slot0?.effort == null
    const slot0AlreadyMatches =
      Boolean(
        slot0 &&
          slot0.backend_id === backendId &&
          slot0.model_id === modelId &&
          slot0.health.kind === 'ready' &&
          slot0EffortMatches,
      ) && !hasResidualDemoSlots

    const ensureInBotChainForTauri = async (): Promise<boolean> => {
      if (slot0AlreadyMatches) return true
      if (!targetBot) return false
      const newSlot: FallbackSlot = {
        backend_id: backendId,
        model_id: modelId,
        effort: wireEffort,
        permission_profile: botChain?.slots[0]?.permission_profile ?? null,
        health: { kind: 'ready' },
      }
      const priorSlots = (botChain?.slots ?? []).filter(
        (s) => isTargetDemo || !isDemoBackendId(s.backend_id, backends),
      )
      const rawSlots = dedupeFallbackSlots([newSlot, ...priorSlots]).slice(0, 32)
      const ok = await saveBotFallbackSlots(targetBot, rawSlots, {
        primaryUiEffort: effort ?? null,
      })
      if (!ok || !isCurrentReq()) return false
      return true
    }

    if (client.mode === 'tauri') {
      const readyInChain = await ensureInBotChainForTauri()
      if (!isCurrentReq()) return
      if (!readyInChain) {
        return
      }
      const effectiveBotId = liveTurn ? liveTurn.bot_id : targetBotId
      const res = await selectTurnModel(
        targetSessionId,
        effectiveBotId,
        backendId,
        modelId,
        wireEffort,
        policy,
      )
      if (!isCurrentReq()) return
      if (res === null) {
        if (!slot0AlreadyMatches && targetBot) {
          const rolledBack = await rollbackBotChainMutation({
            expectedClient: client,
            sessionId: targetSessionId,
            prevBot: targetBot,
            prevChain: botChain,
            prevBotPref,
            prevSelection,
            isCurrent: isCurrentReq,
          })
          if (!isCurrentReq()) return
          if (rolledBack) {
            setReasoningEffort(targetSessionId, prevEffort)
            setSessionBackendOverride(targetSessionId, prevOverride)
          } else {
            setSessionBackendOverride(targetSessionId, null)
            setReasoningEffort(targetSessionId, '')
          }
          return
        }
        setReasoningEffort(targetSessionId, prevEffort)
        setSessionBackendOverride(targetSessionId, prevOverride)
        return
      }
      if (useAppStore.getState().overrideBackendBySession[targetSessionId] != null) {
        setSessionBackendOverride(targetSessionId, null)
      }
      const resolvedNextEffort =
        res.next_turn_effort ??
        wireEffort ??
        resolveAuthoritativeDefaultEffort(selectedModelDesc) ??
        ''
      setReasoningEffort(targetSessionId, resolvedNextEffort)
      return
    }

    if (liveTurn) {
      await switchTurnBackend(targetSessionId, liveTurn.bot_id, backendId, modelId, policy)
      const after = useAppStore.getState()
      if (!isCurrentReq() || after.activeSessionId !== targetSessionId) return
      const res = await selectTurnModel(targetSessionId, targetBotId, backendId, modelId, wireEffort, policy)
      if (!isCurrentReq()) return
      setReasoningEffort(targetSessionId, res !== null ? (res.next_turn_effort ?? '') : prevEffort)
    } else {
      if (!isGroupTarget) {
        setSessionBackendOverride(targetSessionId, { backend_id: backendId, model_id: modelId })
      }
      const res = await selectTurnModel(targetSessionId, targetBotId, backendId, modelId, wireEffort, policy)
      if (!isCurrentReq()) return
      if (res === null) {
        if (!isGroupTarget) {
          setSessionBackendOverride(targetSessionId, prevOverride)
        }
        setReasoningEffort(targetSessionId, prevEffort)
      } else {
        setReasoningEffort(targetSessionId, res.next_turn_effort ?? '')
      }
    }
  }

  const starters =
    workspace.kind === 'unbound'
      ? [t('chat.starterUnbound1'), t('chat.starterUnbound2'), t('chat.starterUnbound3')]
      : [t('chat.starter1'), t('chat.starter2'), t('chat.starter3')]

  const paneCount = paneCountForLayout(splitLayout)
  const secondaryCount = Math.max(0, paneCount - 1)
  const stageClass =
    paneCount <= 1
      ? 'flex min-h-0 flex-1 flex-col overflow-hidden'
      : splitLayout === '1x2'
        ? 'grid min-h-0 flex-1 grid-cols-2 grid-rows-1 gap-px bg-line overflow-hidden'
        : splitLayout === '1x3'
          ? 'grid min-h-0 flex-1 grid-cols-3 grid-rows-1 gap-px bg-line overflow-hidden'
          : 'grid min-h-0 flex-1 grid-cols-2 grid-rows-2 gap-px bg-line overflow-hidden'

  return (
    <div
      data-slot="chat-view"
      data-hex-drop="workspace"
      onDragEnter={(e) => { e.preventDefault(); dragCounterRef.current += 1; setDragOver(true) }}
      onDragOver={(e) => e.preventDefault()}
      onDragLeave={() => { dragCounterRef.current = Math.max(0, dragCounterRef.current - 1); if (dragCounterRef.current === 0) setDragOver(false) }}
      onDrop={(e) => void handleDropFolder(e)}
      className="relative flex h-full flex-col overflow-hidden"
    >
      <input ref={fileInputRef} type="file" multiple className="hidden" data-composer-file-input onChange={(e) => void handleFileInputChange(e, false)} />
      <input
        ref={folderInputRef}
        type="file"
        multiple
        {...({ webkitdirectory: '' } as Record<string, string>)}
        className="hidden"
        data-composer-folder-input
        onChange={(e) => void handleFileInputChange(e, true)}
      />

      <ChatHeader
        sessionId={activeSessionId}
        sessionTitle={sessionTitle}
        isColdStart={isColdStart}
        isStreaming={Boolean(liveTurn)}
        target={target}
        targetName={targetName}
        activeBot={activeBot}
        activeGroup={activeGroup}
        activeGroupMembers={activeGroupMembers}
        workspace={workspace}
        trustedWorkspaces={trustedWorkspaces}
        isTauriMode={isTauriMode}
        macOverride={macOverride}
        openPopover={openComposerPopover}
        onOpenPopoverChange={setComposerPopover}
        onPopoverCloseAutoFocus={handlePopoverCloseAutoFocus}
        onPickTarget={handleTargetPick}
      />

      {dragOver && (
        <div data-slot="workspace-drop-overlay" className="pointer-events-none absolute inset-3 z-20 flex flex-col items-center justify-center gap-2 rounded-[var(--r-panel)] border-2 border-dashed border-[var(--accent)] bg-surface/95 text-ink shadow-[var(--shadow-overlay)]">
          <Icon name="folder" size={24} className="text-accent-ink" />
          <span className="text-[14px] font-medium">{t('chat.workspaceDropHint')}</span>
        </div>
      )}

      <div className={stageClass} data-slot="chat-stage" data-split-layout={splitLayout}>
        <div
          onMouseDown={() => setFocusedPaneIndex(0)}
          className={[
            'flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-[var(--app-main)]',
            paneCount > 1 && focusedPaneIndex === 0 ? 'ring-1 ring-inset ring-[var(--accent)]/40' : '',
          ].join(' ')}
        >
          <div ref={scrollRef} onScroll={onScroll} onWheel={onWheel} onPointerDown={cancelPin} data-slot="chat-scroll-region" className="min-h-0 min-w-0 flex-1 overflow-y-auto px-6 pt-6 pb-14 [overflow-anchor:none]" style={{ scrollPaddingBottom: 180, overflowAnchor: 'none' }}>
            <div className={isColdStart || isSessionLoading ? 'mx-auto flex min-h-full min-w-0 w-full flex-col justify-center gap-4' : 'mx-auto flex min-w-0 w-full flex-col'} style={{ maxWidth: 'var(--col-w)' }}>
              {isSessionLoading ? (
                <div
                  role="status"
                  aria-live="polite"
                  data-slot="chat-session-loading"
                  className="mx-auto flex items-center gap-2 py-8 text-[12.5px] text-ink-3"
                >
                  <PixelGrid />
                  <span>{t('chat.loadingSession')}</span>
                </div>
              ) : isColdStart ? (
                <ChatWelcomeState workspaceBound={workspaceBound} starters={starters} onPickStarter={handlePickStarter} />
              ) : (
                <ChatMessageList
                  entries={entries}
                  liveTurn={liveTurn}
                  sessionRunning={isSessionRunning}
                  sessionId={activeSessionId}
                  isGroupChat={Boolean(activeGroup)}
                  bots={bots}
                  resolveBotAvatar={resolveBotAvatar}
                  backendDisplayName={backendDisplayName}
                  forcedExpandedCalls={forcedExpandedCalls}
                  highlightedCallId={highlightedCallId}
                  highlightedSeq={highlightedSeq}
                  resolvingToolApprovalId={resolvingToolApprovalId}
                  onReply={handleListReply}
                  onRetry={handleListRetry}
                  onEditAndRegenerate={handleListEditAndRegenerate}
                  onForkFromHere={handleListForkFromHere}
                  workspaceRootPath={workspaceRootPath}
                  workspaceScopeId={workspaceScopeId}
                  effectivePermissionMode={effectivePermissionMode}
                  workspaceBound={workspaceBound}
                  hydrationErrorsBySeq={sessionHydrationErrors}
                  onRetryFullTextHydration={handleRetryFullTextHydration}
                  onOpenFile={workspaceScopeId ? handleOpenFileInIde : undefined}
                  onResolveApproval={resolveToolApproval}
                  onContinueTruncatedTurn={handleListContinueTruncated}
                  continuingTruncated={continuingTruncated}
                  hostIsAtBottom={isAtBottom}
                  onProgrammaticJumpStart={detachForProgrammaticJump}
                  onJumpSettled={startHighlightPulse}
                  onSyncSettledAnchor={syncSettledAnchor}
                />
              )}

              {sessionLevelWizards.length > 0 && activeSessionId && (
                <div data-slot="chat-session-ask-wizards" className="mt-3 flex w-full flex-col gap-2">
                  {sessionLevelWizards.map((wiz) => (
                    <AskQuestionWizardCard
                      key={wiz.wizard_id}
                      wizard={wiz}
                      surface="chat"
                      onOpenNeedsYou={(itemId) => {
                        if (itemId) useAppStore.setState({ highlightedNeedsYouId: itemId })
                        setActiveView('needs-you')
                        void refreshNeedsYou(null)
                      }}
                      onOpenFile={workspaceScopeId ? handleOpenFileInIde : undefined}
                    />
                  ))}
                </div>
              )}

              {proposedPlans.length > 0 && activeSessionId && (
                <div data-slot="chat-proposed-plans" className="mt-2 flex w-full flex-col gap-2">
                  {proposedPlans.map((plan) => (
                    <ProposedPlanCard
                      key={plan.plan_id}
                      plan={plan}
                      sessionId={activeSessionId}
                      readOnly={isSessionArchived}
                      onReviewPlan={reviewProposedPlan}
                    />
                  ))}
                </div>
              )}

              {activeSessionId &&
                (() => {
                  const suggestion = detectPassiveHiringSuggestion(entries)
                  if (!suggestion) return null
                  const dismissKey = `${activeSessionId}:${suggestion.sourceSeq ?? 0}`
                  if (
                    dismissedHiringSuggestionsBySession[dismissKey] ||
                    dismissedHiringSuggestionsBySession[activeSessionId]
                  ) {
                    return null
                  }
                  return (
                    <HiringSuggestionCard
                      suggestion={suggestion}
                      onStartInterview={() =>
                        openHiringWithContext({
                          roleIntent: suggestion.roleIntent,
                          roleTitle: suggestion.customTitle?.trim() || t(suggestion.roleTitleKey),
                          sourceSessionId: activeSessionId,
                          sourceSeq: suggestion.sourceSeq ?? null,
                          source: 'passive_suggestion',
                          workspaceScopeId: workspace.kind !== 'unbound' ? workspace.scope_id : null,
                          targetGroupId: activeGroup?.group_id ?? null,
                        })
                      }
                      onDismiss={() => dismissHiringSuggestion(dismissKey)}
                    />
                  )
                })()}

              {inlineError && inlineErrorModel && (
                <div className="relative z-10 mt-4 w-full">
                  <StructuredErrorCard
                    slotName="session-inline-error"
                    model={inlineErrorModel}
                    botLabel={
                      inlineError.bot_id
                        ? (bots.find((b) => b.bot_id === inlineError.bot_id)?.display_name ??
                            inlineError.bot_id)
                        : null
                    }
                    canRetryTurn={canRetryInlineTurn}
                    canRevertTurnCheckpoint={Boolean(
                      hasModifiedWorkspaceInlineError &&
                        activeSessionId &&
                        inlineRevertTurnId &&
                        activeTurnDiff?.checkpoint_available &&
                        !isSessionRunning &&
                        !isSessionArchived,
                    )}
                    revertingTurnCheckpoint={revertingInlineTurn}
                    canResendDraft={Boolean(
                      !isTurnFailureError &&
                        !hasModifiedWorkspaceInlineError &&
                        !hasModifiedWorkspaceTrailingNotice &&
                        inlineError.error.retryable &&
                        !isNonRetryableErrorCode(inlineError.error.code) &&
                        !isSessionRunning &&
                        !isSessionArchived,
                    )}
                    retrying={sessionDeepOpPending === `retry:${activeSessionId}`}
                    continuing={continuingTruncated}
                    onAction={handleStructuredErrorAction}
                    onRetryTurn={
                      activeSessionId ? () => void retryLastTurn(activeSessionId) : undefined
                    }
                    onRevertTurnCheckpoint={
                      hasModifiedWorkspaceInlineError &&
                      activeSessionId &&
                      inlineRevertTurnId &&
                      activeTurnDiff?.checkpoint_available
                        ? async () => {
                            setRevertingInlineTurn(true)
                            try {
                              return await revertTurnCheckpoint(activeSessionId, inlineRevertTurnId)
                            } finally {
                              setRevertingInlineTurn(false)
                            }
                          }
                        : undefined
                    }
                    onResendDraft={() => void handleSend()}
                    onContinueTruncatedTurn={
                      activeSessionId && !isSessionRunning && !isSessionArchived
                        ? () => void handleContinueTruncatedTurn()
                        : undefined
                    }
                  />
                </div>
              )}

              {canRetryLastTurn && !inlineError && activeSessionId && (
                <div
                  data-slot="retry-last-turn-bar"
                  className="mt-4 flex w-full items-center justify-between gap-2 rounded-[var(--r-card)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
                >
                  <span>{t('chat.retryLastTurnHint')}</span>
                  <Button
                    size="xs"
                    variant="default"
                    loading={sessionDeepOpPending === `retry:${activeSessionId}`}
                    data-retry-last-turn-btn
                    onClick={() => void retryLastTurn(activeSessionId)}
                  >
                    <Icon name="refresh" size={12} />
                    {t('chat.retryLastTurn')}
                  </Button>
                </div>
              )}
            </div>
          </div>

          <div className="@container relative shrink-0 px-3 pb-3 @[420px]:px-6 @[420px]:pb-4">
            <div className="mx-auto mb-2 max-w-[var(--col-w)]">
              <VerifyPulseCard sessionId={activeSessionId} />
            </div>
            <ScrollToBottomPill visible={showScrollButton && !isColdStart} hasNewContent={hasNewContent} isStreaming={isSessionRunning} onClick={scrollToBottom} />
            <ChatComposer
              sessionId={activeSessionId}
              mac={mac}
              isTauriMode={isTauriMode}
              isColdStart={isColdStart}
              liveTurnActive={isSessionRunning}
              workspace={workspace}
              observedWorkspacePaths={observedWorkspacePaths}
              activeGroup={activeGroup}
              activeGroupMembers={activeGroupMembers}
              focusedGroupBot={focusedGroupBot}
              activeBackend={activeBackend}
              activeModel={activeModel}
              contextUsage={snapshot?.context_usage}
              backendPopoverOpen={openComposerPopover === 'backend'}
              onBackendPopoverOpenChange={(open) => setComposerPopover(open ? 'backend' : openComposerPopoverRef.current === 'backend' ? null : openComposerPopoverRef.current)}
              onPopoverCloseAutoFocus={handlePopoverCloseAutoFocus}
              textareaRef={textareaRef}
              onOpenFilePicker={(folder) => {
                if (isTauriMode && activeSessionId) { void pickNativeComposerAttachments(activeSessionId); return }
                if (folder) folderInputRef.current?.click()
                else fileInputRef.current?.click()
              }}
              onSend={handleSend}
              onBackendSelect={(backendId, modelId, policy, effort) => void handleBackendSelect(backendId, modelId, policy, effort)}
              onIngestCandidates={ingestCandidates}
              onOpenFileInIde={workspace.kind !== 'unbound' ? handleOpenFileInIde : undefined}
            />
          </div>
        </div>

        {Array.from({ length: secondaryCount }, (_, idx) => {
          const paneIndex = idx + 1
          return (
            <SplitChatPane
              key={`split-pane-${paneIndex}`}
              paneIndex={paneIndex}
              sessionId={splitPaneSessionIds[idx] ?? null}
              focused={focusedPaneIndex === paneIndex}
              onFocus={() => setFocusedPaneIndex(paneIndex)}
              onSelectSession={(sid) => void setSplitPaneSession(paneIndex, sid)}
              onPromotePrimary={(sid) => { void selectSession(sid); setFocusedPaneIndex(0) }}
              onClose={() => closeSplitPane(paneIndex)}
            />
          )
        })}
      </div>
      <AccountSwitchCostModal />
    </div>
  )
}
