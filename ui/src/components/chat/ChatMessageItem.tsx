// P0-6 + V43-TRACK-C ChatMessageItem & LiveTurnMessageItem:
// React.memo + zero whole-map Zustand subscriptions on regular message rows + isolated SystemNoticeItem.
import { memo, useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type {
  Bot,
  BotId,
  ReasoningFold,
  SessionId,
  SessionPermissionMode,
  TimelineEntry,
  ToolApprovalResolution,
  ToolReceiptSummary,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import type { EntryFullTextHydrationError } from '@/stores/sessionSnapshotLoader'
import { stripLeadingEmoji } from '@/lib/grapheme'
import { getSteeredTurnId, isInterruptedAssistant } from '@/lib/timelineEntryFlags'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import {
  extractBotPrefixFromNotice,
  hasModifiedWorkspaceFailure,
  isNonRetryableErrorCode,
  isStructuredSystemNoticeError,
  localizeAssistantRejectionText,
  localizeSystemNoticeMessage,
  parseStructuredChatError,
  shouldSuppressSystemNoticeEntry,
  type StructuredErrorActionKind,
} from '@/lib/formatProtocolError'
import { formatBotDisplayNameForUi } from '@/stores/streamDeltaCoalescer'
import { findLastUserIndexInActiveEpoch } from '@/stores/sessionEpochSlice'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { useAppStore } from '@/store'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { MarkdownBody } from '@/components/MarkdownBody'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import {
  extractMarkdownInlineFingerprints,
  extractReceiptInlineArtifacts,
} from '@/components/artifacts/inlineArtifactPool'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { PixelGrid, Shimmer } from '@/components/ui/spinner'
import { MessageContextMenu } from './ChatContextMenus'
import { formatReplyExcerptForDisplay } from './ChatComposerExtras'
import { StructuredErrorCard } from './StructuredErrorCard'
import { ThinkingBlock } from './ThinkingBlock'
import { ContextEpochDivider } from './ContextEpochDivider'
import { AttachmentCard, MessageActionBar, SwitchoverBanner, ToolReceiptList } from './ChatMessageParts'
import { AskQuestionWizardCard, QuestionBubbleCard } from './AskQuestionWizardCard'
import { EMPTY_ASK_WIZARD_IDS, EMPTY_QUESTION_BUBBLE_IDS } from '@/stores/askCollabSlice'
export { AttachmentCard } from './ChatMessageParts'

const REJECTED_ACTION_SENTINEL = 'Requested action was rejected.'
const CLI_INTEROP_RETURNED_RE = /^Returned from (.+?)(?:\s+CLI)?\.\s*(\d+)\s+new turns? detected\.?$/i
const CLI_INTEROP_NATIVE_DELTA_RE = /^Native (.+?)(?:\s+CLI)? delta \((\d+)\s+turns?\)\.?$/i

function localizeCliInteropGoal(
  rawGoal: string | null | undefined,
  engineLabel: string,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string | null {
  if (!rawGoal) return null
  const trimmed = rawGoal.trim()
  if (!trimmed) return null
  const retMatch = CLI_INTEROP_RETURNED_RE.exec(trimmed) ?? CLI_INTEROP_NATIVE_DELTA_RE.exec(trimmed)
  if (retMatch) {
    const count = Number.parseInt(retMatch[2], 10)
    if (Number.isFinite(count)) {
      return count === 0
        ? t('cliInterop.returnedZeroTurns', { engine: engineLabel })
        : t('cliInterop.returnedWithTurns', { engine: engineLabel, count })
    }
  }
  return trimmed
}

function formatMessageTime(tsMs?: number | null): string {
  if (!tsMs) return ''
  try {
    return new Date(tsMs).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

export interface ChatMessageItemProps {
  entry: TimelineEntry
  sessionId: SessionId | null
  isGroupChat: boolean
  isGroupedContinuation: boolean
  spacingClass: string
  spacingKind: 'cross' | 'same' | 'first'
  retryPrompt: string | null
  hasTurnFailureNotice?: boolean
  liveTurnActive: boolean
  switched: boolean
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  isHighlighted?: boolean
  resolvingToolApprovalId: string | null
  onReply: (seq: number, author: string, selectedText?: string | null, fallbackText?: string) => void
  onRetry?: (prompt: string) => void
  onEditAndRegenerate?: (seq: number, newText: string) => Promise<unknown>
  onForkFromHere?: (seq: number) => Promise<unknown>
  workspaceRootPath?: string | null
  workspaceScopeId?: WorkspaceScopeId | null
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  fullTextHydrationError?: EntryFullTextHydrationError | null
  onRetryFullTextHydration?: (seq: number) => Promise<boolean> | void
  onOpenFile?: (path: string, line?: number) => void
  onOpenLocalPreviewFile?: (href: string) => void | Promise<void>
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
  onContinueTruncatedTurn?: () => void
  continuingTruncated?: boolean
  prevSegmentCount?: number
  prevSegmentRegionId?: string
  isPrevSegmentExpanded?: boolean
  onTogglePrevSegmentExpanded?: () => void
  onForkFromPrevSegment?: () => void
}

const EMPTY_FINGERPRINTS: ReadonlySet<string> = new Set<string>()

function CompletedTurnSubmittedWizardsInner({
  wizardIds,
  turnId,
  onOpenFile,
}: {
  wizardIds: readonly string[]
  turnId: string
  onOpenFile?: (path: string, line?: number) => void
}) {
  const askWizardsById = useAppStore((s) => s.askWizardsById)
  const submittedWizards = useMemo(
    () =>
      wizardIds
        .map((id) => askWizardsById[id])
        .filter(
          (w): w is NonNullable<typeof w> =>
            Boolean(w && w.turn_id === turnId && w.state === 'submitted'),
        )
        .sort((a, b) => a.created_at_ms - b.created_at_ms),
    [wizardIds, askWizardsById, turnId],
  )
  if (submittedWizards.length === 0) return null
  return (
    <div data-slot="assistant-turn-submitted-wizards" className="flex w-full flex-col gap-2">
      {submittedWizards.map((wiz) => (
        <AskQuestionWizardCard key={wiz.wizard_id} wizard={wiz} surface="chat" onOpenFile={onOpenFile} />
      ))}
    </div>
  )
}

const CompletedTurnSubmittedWizards = memo(function CompletedTurnSubmittedWizards({
  sessionId,
  turnId,
  onOpenFile,
}: {
  sessionId: SessionId
  turnId: string
  onOpenFile?: (path: string, line?: number) => void
}) {
  const wizardIds = useAppStore((s) => s.askWizardIdsBySession[sessionId] ?? EMPTY_ASK_WIZARD_IDS)
  if (wizardIds.length === 0) return null
  return <CompletedTurnSubmittedWizardsInner wizardIds={wizardIds} turnId={turnId} onOpenFile={onOpenFile} />
})

function SystemNoticeMessageItem({
  entry,
  sessionId,
  isGroupChat,
  effectivePermissionMode,
  workspaceBound,
  spacingClass,
  spacingKind,
  highlightRing,
  liveTurnActive,
  botName,
  onContinueTruncatedTurn,
  continuingTruncated,
}: {
  entry: TimelineEntry & { kind: Extract<TimelineEntry['kind'], { kind: 'system_notice' }> }
  sessionId: SessionId | null
  isGroupChat: boolean
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  spacingClass: string
  spacingKind: 'cross' | 'same' | 'first'
  highlightRing: string
  liveTurnActive: boolean
  botName: (id: BotId) => string
  onContinueTruncatedTurn?: () => void
  continuingTruncated: boolean
}) {
  const k = entry.kind
  const backends = useAppStore((s) => s.backends)
  const snapshotEntries = useAppStore((s) => (sessionId ? s.snapshots[sessionId]?.entries : undefined))
  const snapshotTruncated = useAppStore((s) => (sessionId ? s.snapshots[sessionId]?.truncated === true : false))
  const snapshotHeadSeq = useAppStore((s) => (sessionId ? (s.snapshots[sessionId]?.head_seq ?? null) : null))
  const sessionArchived = useAppStore((s) => {
    if (!sessionId) return false
    const snap = s.snapshots[sessionId]?.summary
    if (snap) return Boolean(snap.archived)
    return Boolean(s.sessions.find((item) => item.session_id === sessionId)?.archived)
  })
  const sessionIsGroup = useAppStore((s) => {
    if (!sessionId) return false
    const target =
      s.snapshots[sessionId]?.summary.target ??
      s.sessions.find((item) => item.session_id === sessionId)?.target
    return target?.kind === 'group_chat'
  })
  const rawSessionError = useAppStore((s) => (sessionId ? s.sessionErrors[sessionId] : undefined))
  const hasUnresolvedRecovery = useAppStore((s) =>
    s.recoveryQueue === null ||
    s.recoveryQueue.entries.some(
      (c) =>
        (!sessionId || c.session_id === sessionId) &&
        c.status !== 'completed' &&
        c.status !== 'cancelled' &&
        c.disposition.kind !== 'terminal',
    ),
  )
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const requestWorkspacePopoverOpen = useAppStore((s) => s.requestWorkspacePopoverOpen)
  const requestInspectUnknownSideEffect = useAppStore((s) => s.requestInspectUnknownSideEffect)
  const retryLastTurn = useAppStore((s) => s.retryLastTurn)
  const turnDiff = useAppStore((s) => (sessionId ? (s.turnDiffBySession[sessionId] ?? null) : null))
  const loadTurnDiff = useAppStore((s) => s.loadTurnDiff)
  const revertTurnCheckpoint = useAppStore((s) => s.revertTurnCheckpoint)
  const openWorkbenchTab = useAppStore((s) => s.openWorkbenchTab)
  const isRetrying = useAppStore((s) => Boolean(sessionId && s.sessionDeepOpPending === `retry:${sessionId}`))
  const [revertingTurn, setRevertingTurn] = useState(false)

  const noticeModifiedWorkspace =
    isStructuredSystemNoticeError(k.code, k.message) && hasModifiedWorkspaceFailure(k.message)

  useEffect(() => {
    if (!noticeModifiedWorkspace || !sessionId || turnDiff !== null) return
    void loadTurnDiff(sessionId, null, { silent: true })
  }, [noticeModifiedWorkspace, sessionId, turnDiff, loadTurnDiff])

  if (isStructuredSystemNoticeError(k.code, k.message)) {
    const isResolvedUnknownSideEffect =
      rawSessionError?.error.code === 'unknown_side_effect_in_flight' && !hasUnresolvedRecovery
    const activeSessionError = isResolvedUnknownSideEffect ? undefined : rawSessionError
    if (
      shouldSuppressSystemNoticeEntry({
        entry,
        snapshotEntries,
        activeSessionError,
        botDisplayName: botName,
        snapshotTruncated,
        snapshotHeadSeq,
        isResolvedUnknownSideEffect,
      })
    ) {
      return null
    }
    const { botLabel, cleanMessage } = extractBotPrefixFromNotice(k.message)
    const effectiveIsGroupChat = isGroupChat || sessionIsGroup
    const isGroupSpecialistNotice = effectiveIsGroupChat && Boolean(botLabel)
    const lastUserIdx = findLastUserIndexInActiveEpoch(snapshotEntries)
    const trailing = lastUserIdx >= 0 && snapshotEntries ? snapshotEntries.slice(lastUserIdx + 1) : []
    const model = parseStructuredChatError({
      code: k.code,
      message: cleanMessage,
      details: cleanMessage,
      recovery_action:
        k.code === 'unknown_side_effect_in_flight' && sessionId
          ? { kind: 'inspect_unknown_side_effect', session_id: sessionId, turn_id: '' }
          : undefined,
      backends,
      hideSwitchBackend: effectiveIsGroupChat,
      effectivePermissionMode,
      workspaceBound,
    })
    const isRetryableCategory =
      model.category === 'backend_blocked' ||
      model.category === 'cli_unauthenticated' ||
      model.category === 'workspace_required' ||
      model.category === 'backend_transient'
    const isForbiddenCode = isNonRetryableErrorCode(k.code)
    let isLatestUnansweredNotice = true
    if (snapshotEntries && snapshotEntries.length > 0) {
      const hasAnswerAfterUser = trailing.some(
        (e) => e.kind.kind === 'assistant_message' && !isInterruptedAssistant(e.kind),
      )
      const trailingNotices = trailing.filter((e) => e.kind.kind === 'system_notice')
      isLatestUnansweredNotice =
        lastUserIdx >= 0 && !hasAnswerAfterUser && trailingNotices[trailingNotices.length - 1]?.seq === entry.seq
    }
    const isModifiedWorkspaceNotice =
      hasModifiedWorkspaceFailure(k.message) ||
      hasModifiedWorkspaceFailure(cleanMessage) ||
      trailing.some((e) => e.kind.kind === 'system_notice' && hasModifiedWorkspaceFailure(e.kind.message))
    const suppressGroupRetry =
      isGroupSpecialistNotice || (effectiveIsGroupChat && model.rawCode === 'stale_attempt_epoch')
    const canRetryNoticeTurn =
      isRetryableCategory &&
      !isForbiddenCode &&
      !isModifiedWorkspaceNotice &&
      !suppressGroupRetry &&
      Boolean(sessionId) &&
      !liveTurnActive &&
      !sessionArchived &&
      !activeSessionError &&
      isLatestUnansweredNotice
    const handleNoticeAction = (kind: StructuredErrorActionKind, turnId?: string) => {
      if (kind === 'open_permissions_settings') openSettingsOnTab('permissions')
      else if (kind === 'open_providers_settings') openSettingsOnTab('providers')
      else if (kind === 'open_engines_usage') setActiveView('usage')
      else if (kind === 'bind_workspace') requestWorkspacePopoverOpen()
      else if (kind === 'switch_backend' && !effectiveIsGroupChat)
        document.querySelector<HTMLButtonElement>('[data-backend-capsule]')?.click()
      else if (kind === 'inspect_unknown_side_effect' && sessionId) requestInspectUnknownSideEffect(sessionId, turnId)
      else if (kind === 'open_turn_diff' && sessionId) {
        void loadTurnDiff(sessionId, turnId ?? turnDiff?.turn_id ?? null, { silent: true })
        openWorkbenchTab('diff')
      }
      else if (kind === 'retry_last_turn' && canRetryNoticeTurn && sessionId) void retryLastTurn(sessionId)
      else if (kind === 'continue_truncated_turn' && onContinueTruncatedTurn && !liveTurnActive && !sessionArchived)
        onContinueTruncatedTurn()
    }
    const isResolvedUnknown = k.code === 'unknown_side_effect_in_flight' && !hasUnresolvedRecovery && !liveTurnActive
    const canRevertModifiedTurn = Boolean(
      noticeModifiedWorkspace &&
        sessionId &&
        turnDiff?.checkpoint_available &&
        turnDiff.turn_id &&
        !liveTurnActive &&
        !sessionArchived,
    )
    return (
      <div data-entry-seq={entry.seq} data-turn-spacing={spacingKind} className={`w-full ${spacingClass} ${highlightRing}`}>
        <StructuredErrorCard
          model={model}
          botLabel={botLabel}
          resolved={isResolvedUnknown}
          canRetryTurn={canRetryNoticeTurn}
          canRevertTurnCheckpoint={canRevertModifiedTurn}
          revertingTurnCheckpoint={revertingTurn}
          hideSwitchBackend={effectiveIsGroupChat}
          retrying={isRetrying}
          continuing={continuingTruncated}
          onAction={handleNoticeAction}
          onRetryTurn={canRetryNoticeTurn && sessionId ? () => void retryLastTurn(sessionId) : undefined}
          onRevertTurnCheckpoint={
            canRevertModifiedTurn && sessionId && turnDiff?.turn_id
              ? async () => {
                  setRevertingTurn(true)
                  try {
                    return await revertTurnCheckpoint(sessionId, turnDiff.turn_id!)
                  } finally {
                    setRevertingTurn(false)
                  }
                }
              : undefined
          }
          onContinueTruncatedTurn={
            onContinueTruncatedTurn && !liveTurnActive && !sessionArchived ? onContinueTruncatedTurn : undefined
          }
        />
      </div>
    )
  }
  const localizedNoticeMessage = localizeSystemNoticeMessage(k.message, (id) => {
    const resolved = botName(id)
    return resolved && resolved !== id ? resolved : undefined
  })
  return (
    <div
      role={k.severity === 'alert' ? 'alert' : 'status'}
      data-entry-seq={entry.seq}
      data-turn-spacing={spacingKind}
      className={`w-full rounded-[var(--r-card)] bg-inset px-3 py-2 text-[12.5px] text-ink-2 ${spacingClass} ${highlightRing}`}
    >
      {localizedNoticeMessage}
    </div>
  )
}

function ContextEpochDividerItem({
  entry,
  sessionId,
  spacingClass,
  spacingKind,
  highlightRing,
  isGroupChat,
  bots,
  resolveBotAvatar,
  prevSegmentCount,
  prevSegmentRegionId,
  isPrevSegmentExpanded,
  onTogglePrevSegmentExpanded,
  onForkFromPrevSegment,
  onOpenFile,
}: {
  entry: TimelineEntry & { kind: Extract<TimelineEntry['kind'], { kind: 'context_epoch_divider' }> }
  sessionId: SessionId | null
  spacingClass: string
  spacingKind: 'cross' | 'same' | 'first'
  highlightRing: string
  isGroupChat: boolean
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  prevSegmentCount: number
  prevSegmentRegionId: string
  isPrevSegmentExpanded: boolean
  onTogglePrevSegmentExpanded?: () => void
  onForkFromPrevSegment?: () => void
  onOpenFile?: (path: string, line?: number) => void
}) {
  const k = entry.kind
  const windowTokens = useAppStore((s) => (sessionId ? s.snapshots[sessionId]?.context_usage?.window_tokens ?? null : null))
  return (
    <div className={`w-full ${spacingClass} ${highlightRing}`} data-turn-spacing={spacingKind}>
      <ContextEpochDivider
        sessionId={sessionId}
        seq={entry.seq}
        timestampMs={entry.timestamp_ms}
        rotationId={k.rotation_id}
        scope={k.scope}
        inheritMode={k.inherit_mode}
        epochNo={k.epoch_no}
        capsuleId={k.capsule_id}
        tokensBefore={k.tokens_before}
        tokensAfter={k.tokens_after}
        measurementSource={k.measurement_source}
        undoState={k.undo_state}
        windowTokens={windowTokens}
        isGroupChat={isGroupChat}
        bots={bots}
        resolveBotAvatar={resolveBotAvatar}
        prevSegmentCount={prevSegmentCount}
        prevRegionId={prevSegmentRegionId}
        isPrevExpanded={isPrevSegmentExpanded}
        onTogglePrevExpanded={() => onTogglePrevSegmentExpanded?.()}
        onForkFromPrev={onForkFromPrevSegment}
        onOpenFile={onOpenFile}
      />
    </div>
  )
}

export const ChatMessageItem = memo(function ChatMessageItem({
  entry,
  sessionId,
  isGroupChat,
  isGroupedContinuation,
  spacingClass,
  spacingKind,
  retryPrompt,
  hasTurnFailureNotice = false,
  liveTurnActive,
  switched,
  bots,
  resolveBotAvatar,
  backendDisplayName,
  forcedExpandedCalls,
  highlightedCallId,
  isHighlighted = false,
  resolvingToolApprovalId,
  onReply,
  onRetry,
  onEditAndRegenerate, onForkFromHere, workspaceRootPath, workspaceScopeId: propWorkspaceScopeId, effectivePermissionMode, workspaceBound, fullTextHydrationError, onRetryFullTextHydration, onOpenFile, onOpenLocalPreviewFile, onResolveApproval,
  onContinueTruncatedTurn,
  continuingTruncated = false,
  prevSegmentCount = 0,
  prevSegmentRegionId = '',
  isPrevSegmentExpanded = false,
  onTogglePrevSegmentExpanded,
  onForkFromPrevSegment,
}: ChatMessageItemProps) {
  const backends = useAppStore((s) => s.backends)
  const fallbackWorkspaceScopeId = useAppStore((s) => {
    if (propWorkspaceScopeId !== undefined || !sessionId) return null
    const ws = s.snapshots[sessionId]?.summary.workspace ?? s.sessions.find((item) => item.session_id === sessionId)?.workspace
    return ws && ws.kind !== 'unbound' ? ws.scope_id : null
  })
  const workspaceDisplayName = useAppStore((s) => {
    if (!sessionId) return null
    const ws = s.snapshots[sessionId]?.summary.workspace ?? s.sessions.find((item) => item.session_id === sessionId)?.workspace
    return ws && ws.kind !== 'unbound' ? ws.display_name.trim() || null : null
  })
  const workspaceScopeId = propWorkspaceScopeId !== undefined ? propWorkspaceScopeId : fallbackWorkspaceScopeId
  const { t } = useTranslation()
  const [editing, setEditing] = useState(false)
  const [editDraft, setEditDraft] = useState('')
  const [submittingEdit, setSubmittingEdit] = useState(false)
  const [retryingFullText, setRetryingFullText] = useState(false)
  const [dedupedReceipts, setDedupedReceipts] = useState<Record<string, { fp: string; relPath: string }>>({})
  const k = entry.kind
  const inlinePrefix = `msg-${sessionId ?? 's'}-${entry.seq}`
  const assistantText = k.kind === 'assistant_message' ? k.text : ''
  const assistantReceipts = k.kind === 'assistant_message' ? k.tool_receipts : null
  const receiptArtifacts = useMemo(
    () => (assistantReceipts && assistantReceipts.length > 0 ? extractReceiptInlineArtifacts(assistantReceipts, inlinePrefix) : []),
    [assistantReceipts, inlinePrefix],
  )
  // V43-TRACK-C (INV-V43-11): Only compute markdown inline fingerprints when file receipts exist.
  const sourceAFingerprints = useMemo(
    () => (receiptArtifacts.length > 0 && assistantText ? extractMarkdownInlineFingerprints(assistantText) : EMPTY_FINGERPRINTS),
    [receiptArtifacts.length, assistantText],
  )
  const inlineMergedFileByFingerprint = useMemo(() => {
    if (Object.keys(dedupedReceipts).length === 0) return undefined
    const out: Record<string, string> = {}
    for (const item of Object.values(dedupedReceipts)) out[item.fp] = item.relPath
    return out
  }, [dedupedReceipts])
  const handleDuplicateReceipt = useCallback((receiptId: string, fp: string, relPath: string) => {
    setDedupedReceipts((prev) => (prev[receiptId] ? prev : { ...prev, [receiptId]: { fp, relPath } }))
  }, [])
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const botName = (id: BotId, backendId?: string | null) => {
    const found = bots.find((b) => b.bot_id === id)
    return found ? formatBotDisplayNameForUi(found, fallbackChains, backends, 'Hexagon', backendId) : id
  }
  const timestamp = formatMessageTime(entry.timestamp_ms)
  const highlightRing = isHighlighted
    ? 'rounded-[var(--r-card)] bg-hover/60 ring-1 ring-line-strong transition-colors'
    : ''

  if (k.kind === 'user_message') {
    const triggerReply = (selectedText?: string | null) =>
      onReply(entry.seq, 'User', selectedText, k.text)
    const openInlineEdit = () => {
      if (liveTurnActive || !onEditAndRegenerate) return
      setEditDraft(k.text)
      setEditing(true)
    }
    const submitInlineEdit = async () => {
      if (!onEditAndRegenerate || !editDraft.trim()) return
      setSubmittingEdit(true)
      try {
        const result = await onEditAndRegenerate(entry.seq, editDraft.trim())
        if (result) {
          setEditing(false)
        }
      } finally {
        setSubmittingEdit(false)
      }
    }
    const steeredTurnId = getSteeredTurnId(k)
    return (
      <div
        data-entry-seq={entry.seq}
        data-entry-kind="user_message"
        data-steered-turn-id={steeredTurnId ?? undefined}
        data-search-highlighted={isHighlighted ? 'true' : undefined}
        data-turn-spacing={spacingKind}
        className={`group/msg relative flex w-full flex-col items-end gap-1 ${spacingClass} ${highlightRing}`}
      >
        <div className="flex min-w-0 max-w-[82%] flex-col items-end gap-1.5">
          {steeredTurnId && (
            <Badge variant="neutral" data-slot="steered-message-badge">
              {t('chat.steeredBadge')}
            </Badge>
          )}
          {editing ? (
            <div
              data-slot="inline-edit-regenerate"
              className="flex w-full min-w-[min(280px,100%)] max-w-full flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 ring-1 ring-line-strong"
            >
              <textarea
                autoFocus
                rows={3}
                data-edit-regen-textarea
                value={editDraft}
                onChange={(e) => setEditDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') setEditing(false)
                }}
                aria-label={t('chat.editAndRegenerate')}
                className="w-full resize-y rounded-[var(--r-xs)] bg-inset p-2 text-[13.5px] leading-relaxed text-ink ring-1 ring-line outline-none focus:ring-[var(--accent)]"
              />
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11px] text-ink-3">{t('chat.editBranchHint')}</span>
                <div className="flex items-center gap-1.5">
                  <Button size="xs" variant="ghost" onClick={() => setEditing(false)}>
                    {t('common.cancel')}
                  </Button>
                  <Button
                    size="xs"
                    variant="ink"
                    loading={submittingEdit}
                    disabled={!editDraft.trim()}
                    data-edit-regen-submit
                    onClick={() => void submitInlineEdit()}
                  >
                    {t('chat.editAndRegenerateSubmit')}
                  </Button>
                </div>
              </div>
            </div>
          ) : (
            <MessageContextMenu
              messageKey={`user-${entry.seq}`}
              body={k.text}
              onQuickReply={triggerReply}
              onEditAndRegenerate={onEditAndRegenerate ? openInlineEdit : undefined}
              editDisabled={liveTurnActive}
              onForkFromHere={onForkFromHere ? () => void onForkFromHere(entry.seq) : undefined}
              forkDisabled={liveTurnActive}
              className="min-w-0 max-w-full overflow-hidden rounded-[18px] bg-[var(--bubble)] px-4 py-2.5 text-[14px] leading-[1.6] text-ink"
            >
              {k.reply_to && (
                <div
                  data-slot="quoted-reply"
                  className="mb-1.5 min-w-0 max-w-full overflow-hidden rounded-[var(--r-xs)] border-l-2 border-l-[var(--accent)] bg-inset/70 px-2 py-1 text-[11.5px] text-ink-2"
                >
                  <div className="truncate font-medium text-ink">
                    {k.reply_to.author_display === 'User' ? t('common.you') : k.reply_to.author_display}
                  </div>
                  <div className="line-clamp-2 break-words [overflow-wrap:anywhere] text-ink-3">{formatReplyExcerptForDisplay(k.reply_to.excerpt)}</div>
                </div>
              )}
              <div className="hx-md-user min-w-0 max-w-full">
                <MarkdownBody
                  preserveLineBreaks
                  workspaceRootPath={workspaceRootPath}
                  workspaceDisplayName={workspaceDisplayName}
                  inlineSessionId={sessionId}
                  inlineWorkspaceScopeId={workspaceScopeId}
                  onOpenFile={onOpenFile}
                  onOpenLocalPreviewFile={onOpenLocalPreviewFile}
                >
                  {k.text}
                </MarkdownBody>
              </div>
            </MessageContextMenu>
          )}

          {k.attachments.length > 0 && (
            <div className="flex min-w-0 max-w-full flex-col items-end gap-1.5">
              {k.attachments.map((att, idx) => (
                <AttachmentCard key={idx} attachment={att} onOpenFile={onOpenFile} />
              ))}
            </div>
          )}

          {!editing && (
            <MessageActionBar
              text={k.text}
              timestampLabel={timestamp}
              onReply={() => triggerReply()}
              onEdit={onEditAndRegenerate ? openInlineEdit : undefined}
              editDisabled={liveTurnActive}
              onFork={onForkFromHere ? () => void onForkFromHere(entry.seq) : undefined}
              forkDisabled={liveTurnActive}
              onRetry={onRetry ? () => onRetry(k.text) : undefined}
              retryDisabled={liveTurnActive}
            />
          )}
        </div>
      </div>
    )
  }

  if (k.kind === 'switchover_notice') {
    const targetBackendId = k.trace.to_backend_id ?? k.trace.from_backend_id
    return (
      <div className={`w-full ${spacingClass} ${highlightRing}`} data-entry-seq={entry.seq} data-turn-spacing={spacingKind}>
        <SwitchoverBanner
          trace={k.trace}
          botLabel={botName(k.trace.bot_id)}
          targetBackendLabel={backendDisplayName(targetBackendId)}
        />
      </div>
    )
  }

  if (k.kind === 'workspace_changed') {
    const label =
      k.current.kind === 'unbound'
        ? t('chat.workspaceDetach')
        : `${t('chat.workspaceBindApply')}: ${readableWorkspaceName(k.current, t('chat.workspaceBoundLabel'))}`
    return (
      <div
        data-entry-seq={entry.seq}
        className={`sysrow w-full justify-center text-[11.5px] text-ink-3 ${spacingClass} ${highlightRing}`}
        data-turn-spacing={spacingKind}
      >
        <Icon name="folder" size={12} />
        <span>{label}</span>
      </div>
    )
  }

  if (k.kind === 'system_notice') {
    return (
      <SystemNoticeMessageItem
        entry={entry as TimelineEntry & { kind: Extract<TimelineEntry['kind'], { kind: 'system_notice' }> }}
        sessionId={sessionId}
        isGroupChat={isGroupChat}
        effectivePermissionMode={effectivePermissionMode}
        workspaceBound={workspaceBound}
        spacingClass={spacingClass}
        spacingKind={spacingKind}
        highlightRing={highlightRing}
        liveTurnActive={liveTurnActive}
        botName={botName}
        onContinueTruncatedTurn={onContinueTruncatedTurn}
        continuingTruncated={continuingTruncated}
      />
    )
  }

  if (k.kind === 'context_epoch_divider') {
    return (
      <ContextEpochDividerItem
        entry={entry as TimelineEntry & { kind: Extract<TimelineEntry['kind'], { kind: 'context_epoch_divider' }> }}
        sessionId={sessionId}
        spacingClass={spacingClass}
        spacingKind={spacingKind}
        highlightRing={highlightRing}
        isGroupChat={isGroupChat}
        bots={bots}
        resolveBotAvatar={resolveBotAvatar}
        prevSegmentCount={prevSegmentCount}
        prevSegmentRegionId={prevSegmentRegionId}
        isPrevSegmentExpanded={isPrevSegmentExpanded}
        onTogglePrevSegmentExpanded={onTogglePrevSegmentExpanded}
        onForkFromPrevSegment={onForkFromPrevSegment}
        onOpenFile={onOpenFile}
      />
    )
  }

  if (k.kind === 'cli_interop_delta') {
    const summary = k.summary
    const edits = summary.edits ?? []
    const pending = summary.pending ?? []
    const newTurns = summary.new_turns_detected ?? 0
    return (
      <section
        aria-label={t('cliInterop.deltaTitle')}
        data-entry-seq={entry.seq}
        data-entry-kind="cli_interop_delta"
        data-lease-id={k.lease_id}
        data-turn-spacing={spacingKind}
        className={`w-full rounded-[var(--r-card)] bg-inset p-3.5 text-[12.5px] ring-1 ring-line-soft ${spacingClass} ${highlightRing}`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <Icon name="terminal" size={14} className="shrink-0 text-ink-2" />
            <span className="font-semibold text-ink">{t('cliInterop.deltaTitle')}</span>
            <Badge variant="neutral">{backendDisplayName(k.backend_id)}</Badge>
            {k.handoff_mode && (
              <Badge variant="line">
                {k.handoff_mode === 'shared_service_attach'
                  ? t('cliInterop.modeShared')
                  : t('cliInterop.modeExclusive')}
              </Badge>
            )}
            {summary.auth_or_config_only && (
              <Badge variant="line">{t('cliInterop.authConfigOnlyBadge')}</Badge>
            )}
            {summary.auth_changed && (
              <Badge variant="neutral" data-cli-interop-auth-changed>
                {t('cliInterop.authChangedBadge')}
              </Badge>
            )}
            {newTurns > 0 && (
              <Badge variant="line" className="font-mono tabular-nums">
                {t('cliInterop.newTurnsBadge', { count: newTurns })}
              </Badge>
            )}
          </div>
          {timestamp && <span className="font-mono text-[11px] text-ink-3">{timestamp}</span>}
        </div>

        {(() => {
          const localizedGoal = localizeCliInteropGoal(summary.goal, backendDisplayName(k.backend_id), t)
          return localizedGoal ? (
            <p className="mt-2 break-words text-[12.5px] text-ink" data-cli-interop-goal>
              {localizedGoal}
            </p>
          ) : null
        })()}

        {edits.length > 0 && (
          <div className="mt-2 flex flex-col gap-1" data-cli-interop-edits>
            <span className="text-[11px] font-medium text-ink-3">{t('cliInterop.editsLabel')}</span>
            <ul className="space-y-0.5 font-mono text-[11.5px] text-ink-2">
              {edits.map((item, idx) => (
                <li key={`${item}-${idx}`} className="break-all">
                  • {item}
                </li>
              ))}
            </ul>
          </div>
        )}

        {pending.length > 0 && (
          <div className="mt-2 flex flex-col gap-1" data-cli-interop-pending>
            <span className="text-[11px] font-medium text-ink-3">{t('cliInterop.pendingLabel')}</span>
            <ul className="space-y-0.5 text-[11.5px] text-ink-2">
              {pending.map((item, idx) => (
                <li key={`${item}-${idx}`} className="break-words">
                  • {item}
                </li>
              ))}
            </ul>
          </div>
        )}

        {summary.claude_context_epoch_recommended && (
          <div
            role="status"
            data-cli-interop-epoch-caveat
            className="mt-2.5 flex items-center gap-2 rounded-[var(--r-sm)] bg-surface px-2.5 py-2 text-[11.5px] text-orange-ink ring-1 ring-line"
          >
            <Icon name="warn" size={13} className="shrink-0" />
            <span>{t('cliInterop.claudeEpochCaveat')}</span>
          </div>
        )}
      </section>
    )
  }

  const fold: ReasoningFold | null | undefined = k.reasoning_summary
  const botObj = bots.find((b) => b.bot_id === k.bot_id)
  const roleLabel = botObj?.soul?.markdown?.startsWith('# ')
    ? botObj.soul.markdown.split('\n')[0].replace(/^#\s+/, '')
    : null
  const permissionHintCtx =
    effectivePermissionMode !== undefined || workspaceBound !== undefined
      ? { effectivePermissionMode, workspaceBound }
      : undefined
  const localizedRejection = localizeAssistantRejectionText(k.text, permissionHintCtx)
  const isRejectedActionSentinel = k.text.trim() === REJECTED_ACTION_SENTINEL || localizedRejection !== null
  const displayAssistantText = localizedRejection ?? k.text
  const isInterrupted = isInterruptedAssistant(k)
  const resolvedBotLabel = botName(k.bot_id, k.backend_id)
  const triggerAssistantReply = (selectedText?: string | null) =>
    onReply(entry.seq, resolvedBotLabel, isRejectedActionSentinel ? null : selectedText, k.text)

  return (
    <article
      data-entry-seq={entry.seq}
      data-entry-kind="assistant_message"
      data-turn-id={k.turn_id}
      data-interrupted={isInterrupted ? 'true' : undefined}
      data-search-highlighted={isHighlighted ? 'true' : undefined}
      data-turn-spacing={spacingKind}
      data-group-chat={isGroupChat ? 'true' : 'false'}
      className={`group/msg relative grid w-full grid-cols-[32px_minmax(0,1fr)] gap-x-3 ${spacingClass} ${highlightRing}`}
    >
      <div className="flex flex-col items-center">
        {!isGroupedContinuation ? (
          <>
            <BotAvatarWithPresence
              id={k.bot_id}
              name={resolvedBotLabel}
              colorToken={botObj?.color_token}
              customAvatar={resolveBotAvatar(k.bot_id, botObj?.avatar?.hash)}
              status="idle"
              variant="message"
            />
            {isGroupChat && <div aria-hidden="true" className="hx-msg-rail-line mt-1.5" />}
          </>
        ) : (
          isGroupChat && <div aria-hidden="true" className="hx-msg-rail-line -mt-1.5" />
        )}
      </div>

      <div className="flex min-w-0 flex-col gap-1.5">
        {!isGroupedContinuation && (
          <div className="flex min-h-[22px] flex-wrap items-center gap-2 text-[12px]">
            <span className="text-[13.5px] font-semibold tracking-[-0.01em] text-ink">
              {stripLeadingEmoji(resolvedBotLabel)}
            </span>
            {roleLabel && <span className="hx-role-pill max-w-[160px] truncate">{roleLabel}</span>}
            {k.routing_rationale && (
              <Badge variant="neutral" data-routing-rationale>
                {k.routing_rationale}
              </Badge>
            )}
            {isInterrupted && (
              <Badge variant="neutral" data-slot="interrupted-message-badge">
                {t('chat.stoppedBadge')}
              </Badge>
            )}
            {switched ? (
              <span
                data-switchover-badge
                className="inline-flex h-[20px] items-center gap-1 rounded-full bg-inset px-2 font-mono text-[11px] font-medium text-ink-2 ring-1 ring-line-soft"
              >
                <Icon name="bolt" size={11} className="text-ink-3" />
                {backendDisplayName(k.backend_id)} · {k.model_id}
              </span>
            ) : (
              <span
                data-message-engine-meta
                className="inline-flex items-center gap-1 font-mono text-[11px] text-ink-3 opacity-70 transition-opacity duration-150 group-hover/msg:opacity-100 group-focus-within/msg:opacity-100"
              >
                <ProviderIcon
                  iconKey={iconKeyForBackendStatus(
                    backends.find((b) => b.backend_id === k.backend_id) ?? { backend_id: k.backend_id },
                  )}
                  size={14}
                />
                <span>
                  {backendDisplayName(k.backend_id)} · {k.model_id}
                </span>
              </span>
            )}
          </div>
        )}

        <div
          data-slot="message-content-surface"
          className={[
            'hx-msg-body-text flex min-w-0 flex-col gap-2',
            isGroupChat ? 'hx-group-msg-surface' : '',
          ].join(' ')}
        >
          {isGroupedContinuation && isInterrupted && (
            <div className="flex items-center">
              <Badge variant="neutral" data-slot="interrupted-message-badge">
                {t('chat.stoppedBadge')}
              </Badge>
            </div>
          )}
          {fold && (
            <ThinkingBlock summary={fold.summary_text} durationMs={fold.duration_ms} tokPerSec={fold.tok_per_sec} />
          )}
          <ToolReceiptList
            receipts={k.tool_receipts}
            turnId={k.turn_id}
            sessionId={sessionId}
            effectivePermissionMode={effectivePermissionMode}
            workspaceBound={workspaceBound}
            forcedExpandedCalls={forcedExpandedCalls}
            highlightedCallId={highlightedCallId}
            resolvingApprovalId={resolvingToolApprovalId}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
          {!fold &&
            !hasTurnFailureNotice &&
            k.text.trim() === '' &&
            displayAssistantText.trim() === '' &&
            k.tool_receipts.length > 0 &&
            k.tool_receipts.every(
              (r) => r.status === 'committed' && r.tool_name !== 'native_permission_denied',
            ) && (
              <p
                data-slot="assistant-tools-only-note"
                className="text-[12px] leading-relaxed text-ink-3"
              >
                {t('chat.toolsCompletedSummary', { count: k.tool_receipts.length })}
              </p>
            )}
          {receiptArtifacts.filter((art) => !dedupedReceipts[art.id]).map((art) => (
            <InlineArtifactPreviewCard
              key={art.id}
              id={art.id}
              kind={art.kind}
              title={art.title}
              relPath={art.relPath}
              absPath={art.absPath}
              sessionId={sessionId}
              workspaceScopeId={workspaceScopeId}
              dedupFingerprints={sourceAFingerprints}
              onDuplicateDetected={handleDuplicateReceipt}
            />
          ))}
          {(displayAssistantText.trim().length > 0 || k.tool_receipts.length === 0) && (
            <MessageContextMenu
              messageKey={`asst-${entry.seq}`}
              body={k.text}
              onQuickReply={triggerAssistantReply}
              onForkFromHere={onForkFromHere ? () => void onForkFromHere(entry.seq) : undefined}
              forkDisabled={liveTurnActive}
              className="msg-body min-w-0 w-full max-w-full border-0 bg-transparent p-0"
            >
              <MarkdownBody
                workspaceRootPath={workspaceRootPath}
                workspaceDisplayName={workspaceDisplayName}
                onOpenFile={onOpenFile}
                onOpenLocalPreviewFile={onOpenLocalPreviewFile}
                allowInlineArtifactCard
                inlineArtifactPrefix={inlinePrefix}
                inlineSessionId={sessionId}
                inlineWorkspaceScopeId={workspaceScopeId}
                inlineMergedFileByFingerprint={inlineMergedFileByFingerprint}
              >
                {displayAssistantText}
              </MarkdownBody>
            </MessageContextMenu>
          )}
          {fullTextHydrationError && (
            <div
              role="status"
              data-slot="assistant-full-text-status"
              data-hydration-error-code={fullTextHydrationError.code}
              className="mt-1 flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
            >
              <span>{t('chat.fullTextHydrationFailed')}</span>
              {onRetryFullTextHydration && (
                <Button
                  size="xs"
                  variant="default"
                  loading={retryingFullText}
                  disabled={retryingFullText}
                  data-retry-full-text=""
                  onClick={async () => {
                    setRetryingFullText(true)
                    try {
                      await onRetryFullTextHydration(entry.seq)
                    } finally {
                      setRetryingFullText(false)
                    }
                  }}
                >
                  {t('chat.fullTextHydrationRetry')}
                </Button>
              )}
            </div>
          )}
          {sessionId && k.turn_id && (
            <CompletedTurnSubmittedWizards sessionId={sessionId} turnId={k.turn_id} onOpenFile={onOpenFile} />
          )}
        </div>

        <MessageActionBar
          text={k.text}
          timestampLabel={timestamp}
          onReply={() => triggerAssistantReply()}
          onFork={onForkFromHere ? () => void onForkFromHere(entry.seq) : undefined}
          forkDisabled={liveTurnActive}
          onRetry={retryPrompt && onRetry ? () => onRetry(retryPrompt) : undefined}
          retryDisabled={liveTurnActive}
        />
      </div>
    </article>
  )
})

export const LiveTurnMessageItem = memo(function LiveTurnMessageItem({
  liveTurn,
  sessionId,
  isGroupChat,
  switched,
  spacingClass = 'pt-6',
  bots,
  resolveBotAvatar,
  backendDisplayName,
  forcedExpandedCalls,
  highlightedCallId,
  resolvingToolApprovalId,
  workspaceRootPath, workspaceScopeId: propWorkspaceScopeId, effectivePermissionMode, workspaceBound, onOpenFile, onOpenLocalPreviewFile, onResolveApproval,
}: {
  liveTurn: {
    turn_id: string
    attempt_epoch: number
    bot_id: BotId
    backend_id: string
    model_id: string
    reasoning: string
    reasoning_elapsed_ms: number
    live_tok_per_sec: number | null
    tool_receipts: ToolReceiptSummary[]
    text: string
  }
  sessionId: SessionId | null
  isGroupChat: boolean
  switched: boolean
  spacingClass?: string
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  resolvingToolApprovalId: string | null
  workspaceRootPath?: string | null
  workspaceScopeId?: WorkspaceScopeId | null
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  onOpenFile?: (path: string, line?: number) => void
  onOpenLocalPreviewFile?: (href: string) => void | Promise<void>
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const fallbackWorkspaceScopeId = useAppStore((s) => {
    if (propWorkspaceScopeId !== undefined || !sessionId) return null
    const ws = s.snapshots[sessionId]?.summary.workspace ?? s.sessions.find((item) => item.session_id === sessionId)?.workspace
    return ws && ws.kind !== 'unbound' ? ws.scope_id : null
  })
  const workspaceDisplayName = useAppStore((s) => {
    if (!sessionId) return null
    const ws = s.snapshots[sessionId]?.summary.workspace ?? s.sessions.find((item) => item.session_id === sessionId)?.workspace
    return ws && ws.kind !== 'unbound' ? ws.display_name.trim() || null : null
  })
  const workspaceScopeId = propWorkspaceScopeId !== undefined ? propWorkspaceScopeId : fallbackWorkspaceScopeId
  const wizardIds = useAppStore((s) =>
    sessionId ? s.askWizardIdsBySession[sessionId] ?? EMPTY_ASK_WIZARD_IDS : EMPTY_ASK_WIZARD_IDS,
  )
  const askWizardsById = useAppStore((s) => s.askWizardsById)
  const bubbleIds = useAppStore((s) =>
    sessionId
      ? s.questionBubbleIdsBySession[sessionId] ?? EMPTY_QUESTION_BUBBLE_IDS
      : EMPTY_QUESTION_BUBBLE_IDS,
  )
  const questionBubblesById = useAppStore((s) => s.questionBubblesById)
  const activeWizards = useMemo(
    () =>
      wizardIds
        .map((id) => askWizardsById[id])
        .filter((w): w is NonNullable<typeof w> => Boolean(w && w.turn_id === liveTurn.turn_id))
        .sort((a, b) => a.created_at_ms - b.created_at_ms),
    [wizardIds, askWizardsById, liveTurn.turn_id],
  )
  const pendingBubbles = useMemo(
    () =>
      bubbleIds
        .map((id) => questionBubblesById[id])
        .filter(
          (b): b is NonNullable<typeof b> => Boolean(b && (b.state ?? 'pending') === 'pending'),
        ),
    [bubbleIds, questionBubblesById],
  )
  const botObj = bots.find((b) => b.bot_id === liveTurn.bot_id)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const label = botObj
    ? formatBotDisplayNameForUi(botObj, fallbackChains, backends, 'Hexagon', liveTurn.backend_id)
    : liveTurn.bot_id
  const livePermissionHintCtx =
    effectivePermissionMode !== undefined || workspaceBound !== undefined
      ? { effectivePermissionMode, workspaceBound }
      : undefined
  const displayLiveText =
    localizeAssistantRejectionText(liveTurn.text, livePermissionHintCtx) ?? liveTurn.text

  return (
    <article
      data-slot="live-turn"
      data-turn-id={liveTurn.turn_id}
      data-attempt-epoch={liveTurn.attempt_epoch}
      className={`hx-enter-subtle group/msg grid w-full grid-cols-[32px_minmax(0,1fr)] gap-x-3 ${spacingClass}`}
    >
      <div className="flex flex-col items-center">
        <BotAvatarWithPresence
          id={liveTurn.bot_id}
          name={label}
          colorToken={botObj?.color_token}
          customAvatar={resolveBotAvatar(liveTurn.bot_id, botObj?.avatar?.hash)}
          status="working"
          variant="message"
        />
        {isGroupChat && <div aria-hidden="true" className="hx-msg-rail-line mt-1.5" />}
      </div>
      <div className="flex min-w-0 flex-col gap-1.5">
        <div className="flex min-h-[22px] items-center gap-2 text-[12px]">
          <span className="text-[13.5px] font-semibold tracking-[-0.01em] text-ink">{stripLeadingEmoji(label)}</span>
          {switched ? (
            <span
              data-switchover-badge
              className="inline-flex h-[20px] items-center gap-1 rounded-full bg-inset px-2 font-mono text-[11px] font-medium text-ink-2 ring-1 ring-line-soft"
            >
              <Icon name="bolt" size={11} className="text-ink-3" />
              {backendDisplayName(liveTurn.backend_id)} · {liveTurn.model_id}
            </span>
          ) : (
            <span data-message-engine-meta className="inline-flex items-center gap-1 font-mono text-[11px] text-ink-3">
              <ProviderIcon
                iconKey={iconKeyForBackendStatus(
                  backends.find((b) => b.backend_id === liveTurn.backend_id) ?? { backend_id: liveTurn.backend_id },
                )}
                size={14}
              />
              <span>
                {backendDisplayName(liveTurn.backend_id)} · {liveTurn.model_id}
              </span>
            </span>
          )}
        </div>
        <div className={['hx-msg-body-text flex min-w-0 flex-col gap-2', isGroupChat ? 'hx-group-msg-surface' : ''].join(' ')}>
          {liveTurn.reasoning && (
            <ThinkingBlock
              summary={liveTurn.reasoning}
              durationMs={liveTurn.reasoning_elapsed_ms}
              tokPerSec={liveTurn.live_tok_per_sec}
              live
            />
          )}
          <ToolReceiptList
            receipts={liveTurn.tool_receipts}
            turnId={liveTurn.turn_id}
            sessionId={sessionId}
            effectivePermissionMode={effectivePermissionMode}
            workspaceBound={workspaceBound}
            forcedExpandedCalls={forcedExpandedCalls}
            highlightedCallId={highlightedCallId}
            resolvingApprovalId={resolvingToolApprovalId}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
          {liveTurn.text ? (
            <div className="msg-body live min-w-0 w-full max-w-full border-0 bg-transparent p-0" data-streaming-caret="true">
              <MarkdownBody
                workspaceRootPath={workspaceRootPath}
                workspaceDisplayName={workspaceDisplayName}
                inlineSessionId={sessionId}
                inlineWorkspaceScopeId={workspaceScopeId ?? null}
                onOpenFile={onOpenFile}
                onOpenLocalPreviewFile={onOpenLocalPreviewFile}
                allowInlineArtifactCard={false}
                streaming
              >
                {displayLiveText}
              </MarkdownBody>
            </div>
          ) : (
            <div role="status" className="inline-flex items-center gap-2 text-[12.5px] text-ink-2">
              <PixelGrid />
              <Shimmer>{t('chat.reasoningLive')}</Shimmer>
            </div>
          )}
          {activeWizards.map((wiz) => (
            <AskQuestionWizardCard key={wiz.wizard_id} wizard={wiz} onOpenFile={onOpenFile} />
          ))}
          {pendingBubbles.map((bubble) => (
            <QuestionBubbleCard key={bubble.bubble_id} bubble={bubble} onOpenFile={onOpenFile} />
          ))}
        </div>
      </div>
    </article>
  )
})
