// P0-2 + §3.3 Minimal Single-Row ChatComposer (<= 440 lines, atomic Zustand selectors, 32×32 inverted icon-only Send/Stop).
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUp, CornerDownLeft, Plus, Square, Zap } from 'lucide-react'
import type { AgentBackendStatus, Bot, BotId, ContextUsage, EpochInheritMode, EpochRotationScope, Group, MidTurnSwitchPolicy, SessionId, SlashCommandEntry, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isComposingEvent } from '@/keymap'
import { collectFromFileList, extractClipboardImages, type IncomingAttachmentCandidate } from '@/lib/attachments'
import {
  composeOutgoingMessage,
  expandSnippetIntoDraft,
  getPasteMetrics,
  isLikelyCodeSnippet,
  shouldCollapsePaste,
  toggleCodeFormatting,
  toggleWrapSelection,
  tryAutoCompleteCodeFenceOnEnter,
  type PastedSnippet,
  type TextEditResult,
} from '@/lib/markdownComposer'
import { formatBytes } from '@/lib/formatBytes'
import { resolveActiveTurnIdForCancel } from '@/lib/runningTurnTruth'
import { toastError } from '@/toast'
import { AttachmentCard } from './ChatMessageParts'
import { ComposerAttachmentTray } from './ComposerAttachmentTray'
import { ComposerQueueBar } from './ComposerQueueBar'
import { DiffAnnotationChips } from './DiffAnnotationChips'
import { ComposerMentionPopover, ComposerPasteCapsules, ComposerPathPopover, type PathOption } from './ChatComposerOverlays'
import { ComposerSlashPopover } from './ComposerSlashPopover'
import { ContextRingTrigger } from './ContextWindowPopover'
import { EpochConfirmBanner } from './EpochConfirmBanner'
import { UnifiedModelPickerPopover } from './UnifiedModelPickerPopover'
import { GroupMemberRoutesCapsule, GroupReplyTargetControl, PermissionShieldControl, QuickReplyBar } from './ChatComposerExtras'
import { ComposerVoiceBar, ComposerVoiceMicTrigger, ComposerVoicePolishCapsule } from './ComposerVoiceBar'
import { DraftConflictMergeBar } from './DraftConflictMergeBar'

const COMPOSER_MIN_HEIGHT = 44
const COMPOSER_MAX_HEIGHT = 220
export const MAX_SEND_MESSAGE_TEXT_BYTES = 16 * 1024
const EMPTY_PASTED_SNIPPETS: PastedSnippet[] = []

const utf8Encoder = new TextEncoder()
const MENTION_LEFT_WORD_RE = /[A-Za-z0-9._-]/
const MENTION_RIGHT_WORD_RE = /[A-Za-z0-9_-]/

function hasMentionToken(text: string, displayName: string): boolean {
  const trimmed = displayName.trim()
  if (!text || trimmed.length === 0) return false
  const token = `@${trimmed}`
  let searchFrom = 0
  while (searchFrom < text.length) {
    const idx = text.indexOf(token, searchFrom)
    if (idx < 0) return false
    const end = idx + token.length
    const prevChar = idx > 0 ? text[idx - 1] : ''
    const nextChar = end < text.length ? text[end] : ''
    const leftOk = idx === 0 || !MENTION_LEFT_WORD_RE.test(prevChar)
    const rightOk = end === text.length || !MENTION_RIGHT_WORD_RE.test(nextChar)
    if (leftOk && rightOk) return true
    searchFrom = end
  }
  return false
}

function extractMentionedBotIds(text: string, pool: readonly Bot[]): BotId[] {
  if (!text || pool.length === 0) return []
  const sorted = [...pool]
    .filter((b) => b.display_name.trim().length > 0)
    .sort((a, b) => b.display_name.length - a.display_name.length)
  const found: Array<{ index: number; botId: BotId }> = []
  const claimed: Array<[number, number]> = []
  const isClaimed = (start: number, end: number) =>
    claimed.some(([s, e]) => start < e && end > s)

  for (const bot of sorted) {
    const token = `@${bot.display_name}`
    let searchFrom = 0
    while (searchFrom < text.length) {
      const idx = text.indexOf(token, searchFrom)
      if (idx < 0) break
      const end = idx + token.length
      const prevChar = idx > 0 ? text[idx - 1] : ''
      const nextChar = end < text.length ? text[end] : ''
      const leftOk = idx === 0 || !MENTION_LEFT_WORD_RE.test(prevChar)
      const rightOk = end === text.length || !MENTION_RIGHT_WORD_RE.test(nextChar)
      if (leftOk && rightOk && !isClaimed(idx, end)) {
        found.push({ index: idx, botId: bot.bot_id })
        claimed.push([idx, end])
      }
      searchFrom = end
    }
  }

  found.sort((a, b) => a.index - b.index)
  const ordered: BotId[] = []
  for (const item of found) {
    if (!ordered.includes(item.botId)) ordered.push(item.botId)
  }
  return ordered
}

export interface ChatComposerProps {
  sessionId: SessionId | null
  mac: boolean
  isTauriMode: boolean
  isColdStart?: boolean
  liveTurnActive: boolean
  workspace: WorkspaceScope
  observedWorkspacePaths: string[]
  activeGroup: Group | null
  activeGroupMembers: Bot[]
  focusedGroupBot?: Bot | null
  activeBackend: AgentBackendStatus | null
  activeModel: string
  contextUsage?: ContextUsage | null
  backendPopoverOpen: boolean
  onBackendPopoverOpenChange: (open: boolean) => void
  onPopoverCloseAutoFocus: (e: Event) => void
  textareaRef: React.RefObject<HTMLTextAreaElement | null>
  onOpenFilePicker: (folder: boolean) => void
  onSend: (explicitText?: string, mentions?: BotId[]) => Promise<void>
  onBackendSelect: (
    backendId: string,
    modelId: string,
    policy: MidTurnSwitchPolicy,
    effort?: string | null,
  ) => void
  onIngestCandidates: (candidates: IncomingAttachmentCandidate[]) => Promise<void>
  onOpenFileInIde?: (path: string) => void
}

export function ChatComposer(props: ChatComposerProps) {
  const {
    sessionId,
    mac,
    isTauriMode,
    isColdStart = false,
    liveTurnActive,
    workspace,
    observedWorkspacePaths,
    activeGroup,
    activeGroupMembers,
    focusedGroupBot = null,
    activeBackend,
    activeModel,
    contextUsage,
    backendPopoverOpen,
    onBackendPopoverOpenChange,
    onPopoverCloseAutoFocus,
    textareaRef,
    onOpenFilePicker,
    onSend,
    onBackendSelect,
    onIngestCandidates,
    onOpenFileInIde,
  } = props

  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const draft = useAppStore((s) => (sessionId ? s.draftsBySession[sessionId] ?? '' : ''))
  const rawPastedSnippets = useAppStore((s) => (sessionId ? s.pastedSnippetsBySession[sessionId] : undefined))
  const pastedSnippets = rawPastedSnippets ?? EMPTY_PASTED_SNIPPETS
  const attachments = useAppStore((s) => (sessionId ? s.attachmentsBySession[sessionId] : undefined)) ?? []
  const richAttachments = useAppStore((s) => (sessionId ? s.richAttachmentsBySession[sessionId] : undefined)) ?? []
  const activeReplyTo = useAppStore((s) => (sessionId ? s.replyToBySession[sessionId] ?? null : null))
  const snapshotPerm = useAppStore((s) => (sessionId ? s.snapshots[sessionId]?.summary.permission_mode : undefined))
  const storedPerm = useAppStore((s) => (sessionId ? s.permissionModeBySession[sessionId] : undefined))
  const permissionMode = snapshotPerm ?? storedPerm ?? 'controlled_approval'
  const groupReplyTarget = useAppStore((s) => (sessionId ? s.groupReplyTargetBySession[sessionId] : undefined)) ?? { mode: 'smart' as const }
  const queuedMessages = useAppStore((s) => (sessionId ? s.queuedMessagesBySession[sessionId] : undefined)) ?? []
  const stashedDraft = useAppStore((s) => (sessionId ? s.stashedDraftBySession[sessionId] ?? null : null))
  const hasStashedMedia = useAppStore((s) =>
    Boolean(
      sessionId &&
        ((s.stashedAttachmentsBySession[sessionId]?.length ?? 0) > 0 ||
          (s.stashedRichAttachmentsBySession[sessionId]?.length ?? 0) > 0 ||
          (s.stashedPastedSnippetsBySession[sessionId]?.length ?? 0) > 0),
    ),
  )
  const draftSaveWarning = useAppStore((s) => (sessionId ? s.draftSaveWarningBySession[sessionId] ?? null : null))
  const liveTurn = useAppStore((s) => (sessionId ? s.liveTurns[sessionId] ?? null : null))
  const backendOverride = useAppStore((s) => (sessionId ? s.overrideBackendBySession[sessionId] ?? null : null))
  const lastSteerOutcome = useAppStore((s) => (sessionId ? s.lastSteerOutcomeBySession[sessionId] ?? null : null))
  const steerInFlight = useAppStore((s) => (sessionId ? Boolean(s.steeringInFlightBySession[sessionId]) : false))
  const pendingDiffAnnotations = useAppStore((s) => (sessionId ? s.pendingDiffAnnotationsBySession[sessionId] : undefined)) ?? []
  const sendShortcutMode = useAppStore((s) => s.appSettings.send_shortcut_mode ?? 'enter')
  const activeMediaBatchId = useAppStore((s) => s.activeMediaBatchId)
  const rejectedNotices = useAppStore((s) => (sessionId ? s.rejectedAttachmentsBySession[sessionId] : undefined)) ?? []
  const recentMentionIds = useAppStore((s) => s.recentMentionIds)

  const setSessionDraft = useAppStore((s) => s.setSessionDraft)
  const flushPendingDraftSave = useAppStore((s) => s.flushPendingDraftSave)
  const addPastedSnippet = useAppStore((s) => s.addPastedSnippet)
  const removePastedSnippet = useAppStore((s) => s.removePastedSnippet)
  const addAttachment = useAppStore((s) => s.addAttachment)
  const removeAttachment = useAppStore((s) => s.removeAttachment)
  const removeRichAttachment = useAppStore((s) => s.removeRichAttachment)
  const setReplyTo = useAppStore((s) => s.setReplyTo)
  const recordMentionUse = useAppStore((s) => s.recordMentionUse)
  const setSessionPermissionMode = useAppStore((s) => s.setSessionPermissionMode)
  const setGroupReplyTarget = useAppStore((s) => s.setGroupReplyTarget)
  const compactSessionContext = useAppStore((s) => s.compactSessionContext)
  const handoffSession = useAppStore((s) => s.handoffSession)
  const rotateContextEpoch = useAppStore((s) => s.rotateContextEpoch)
  const setContextEpochDrawerOpen = useAppStore((s) => s.setContextEpochDrawerOpen)
  const cancelActiveTurn = useAppStore((s) => s.cancelActiveTurn)
  const cancelActiveMediaBatch = useAppStore((s) => s.cancelActiveMediaBatch)
  const dismissRejectedAttachment = useAppStore((s) => s.dismissRejectedAttachment)
  const pasteNativeComposerImage = useAppStore((s) => s.pasteNativeComposerImage)
  const editQueuedMessage = useAppStore((s) => s.editQueuedMessage)
  const removeQueuedMessage = useAppStore((s) => s.removeQueuedMessage)
  const enqueueComposerMessage = useAppStore((s) => s.enqueueComposerMessage)
  const steerActiveTurn = useAppStore((s) => s.steerActiveTurn)
  const interruptAndRequeueQueued = useAppStore((s) => s.interruptAndRequeueQueued)
  const dismissSteerOutcome = useAppStore((s) => s.dismissSteerOutcome)
  const removeDiffAnnotation = useAppStore((s) => s.removeDiffAnnotation)
  const navigatePromptHistory = useAppStore((s) => s.navigatePromptHistory)
  const resetPromptHistoryCursor = useAppStore((s) => s.resetPromptHistoryCursor)
  const toggleStashDraft = useAppStore((s) => s.toggleStashDraft)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const openVirtualPreviewFile = useAppStore((s) => s.openVirtualPreviewFile)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const slashCommands = useAppStore((s) => s.slashCommands)
  const refreshSlashCommands = useAppStore((s) => s.refreshSlashCommands)
  const expandSlashCommand = useAppStore((s) => s.expandSlashCommand)
  const onVoiceDraftEdited = useAppStore((s) => s.onVoiceDraftEdited)
  const revertVoicePolishToRaw = useAppStore((s) => s.revertVoicePolishToRaw)
  const dismissVoicePolish = useAppStore((s) => s.dismissVoicePolish)
  const directBotId = useAppStore((s) => {
    if (!sessionId) return null
    const target =
      s.sessions.find((item) => item.session_id === sessionId)?.target ??
      s.snapshots[sessionId]?.summary.target
    return target?.kind === 'direct_bot' ? target.bot_id : null
  })

  const [mentionQuery, setMentionQuery] = useState<string | null>(null)
  const [pathQuery, setPathQuery] = useState<string | null>(null)
  const [slashQuery, setSlashQuery] = useState<string | null>(null)
  const [popoverIndexState, setPopoverIndexState] = useState<{ key: string; index: number }>({ key: '', index: 0 })
  const popoverQueryKey = `${mentionQuery ?? ''}\0${pathQuery ?? ''}\0${slashQuery ?? ''}`
  const popoverActiveIndex = popoverIndexState.key === popoverQueryKey ? popoverIndexState.index : 0
  const setPopoverActiveIndex = (next: number | ((prev: number) => number)) => {
    setPopoverIndexState((cur) => {
      const base = cur.key === popoverQueryKey ? cur.index : 0
      const resolved = typeof next === 'function' ? next(base) : next
      return { key: popoverQueryKey, index: resolved }
    })
  }
  const [selectedMentions, setSelectedMentions] = useState<BotId[]>([])
  const [expandedPasteState, setExpandedPasteState] = useState<{ sessionId: string | null; ids: Record<string, boolean> }>({
    sessionId: null,
    ids: {},
  })
  const [selectionSeq, setSelectionSeq] = useState(0)
  const savedSelRef = useRef<{ start: number; end: number } | null>(null)
  const pendingSelRef = useRef<{ start: number; end: number } | null>(null)
  const restoreFocusRef = useRef(false)
  const convertingPasteIdsRef = useRef<Set<string>>(new Set())

  const expandedPasteIds = expandedPasteState.sessionId === sessionId ? expandedPasteState.ids : {}
  const setExpandedPasteIds = (updater: (prev: Record<string, boolean>) => Record<string, boolean>) =>
    setExpandedPasteState((cur) => ({ sessionId, ids: updater(cur.sessionId === sessionId ? cur.ids : {}) }))

  const hasSendableRichAttachments = richAttachments.some((a) => !a.missingOnDisk)
  const composedTextBytes = useMemo(() => {
    const composed = pastedSnippets.length > 0 ? composeOutgoingMessage(draft, pastedSnippets) : draft.trim()
    return composed.length > 0 ? utf8Encoder.encode(composed).byteLength : 0
  }, [draft, pastedSnippets])
  const composedPasteBytes = pastedSnippets.length > 0 ? composedTextBytes : 0
  const isOverMessageByteLimit = composedTextBytes > MAX_SEND_MESSAGE_TEXT_BYTES
  const canSend =
    Boolean(sessionId) &&
    !isOverMessageByteLimit &&
    (draft.trim().length > 0 || pastedSnippets.length > 0 || attachments.length > 0 || hasSendableRichAttachments)
  const hasReadyEngine = backends.length === 0 || backends.some((b) => b.ui_status.primary === 'ready')
  const effectiveSteerBackend =
    (liveTurn?.backend_id ? backends.find((b) => b.backend_id === liveTurn.backend_id) : null) ??
    (backendOverride?.backend_id ? backends.find((b) => b.backend_id === backendOverride.backend_id) : null) ??
    activeBackend
  const steerCapability = effectiveSteerBackend?.steer_capability ?? 'unsupported'
  const trimmedDraft = draft.trim()
  const hasSteerablePlainDraft =
    Boolean(sessionId) &&
    liveTurnActive &&
    trimmedDraft.length > 0 &&
    !trimmedDraft.startsWith('/') &&
    pastedSnippets.length === 0 &&
    attachments.length === 0 &&
    !hasSendableRichAttachments &&
    !isOverMessageByteLimit

  useEffect(() => {
    savedSelRef.current = null
    pendingSelRef.current = null
    restoreFocusRef.current = false
  }, [sessionId])

  const workspaceScopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
  const activeBotId: BotId | null = activeGroup ? null : directBotId
  const activeBot = activeBotId ? bots.find((b) => b.bot_id === activeBotId) ?? null : null
  const isReadOnlyBot = activeBot?.tool_permissions.kind === 'read_only'
  const memberIdsKey = activeGroupMembers.map((m) => m.bot_id).join(',')
  const composerContextKey = `${sessionId ?? ''}\0${activeGroup?.group_id ?? ''}\0${memberIdsKey}`
  const [prevComposerContextKey, setPrevComposerContextKey] = useState(composerContextKey)
  if (prevComposerContextKey !== composerContextKey) {
    setPrevComposerContextKey(composerContextKey)
    setSelectedMentions([])
    setMentionQuery(null)
    setPathQuery(null)
    setSlashQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
  }

  useEffect(() => {
    void refreshSlashCommands(workspaceScopeId, activeBotId)
  }, [workspaceScopeId, activeBotId, refreshSlashCommands])

  useLayoutEffect(() => {
    const el = textareaRef.current
    if (!el) return
    if (restoreFocusRef.current) {
      restoreFocusRef.current = false
      el.focus()
    }
    if (pendingSelRef.current) {
      const { start, end } = pendingSelRef.current
      pendingSelRef.current = null
      const s = Math.max(0, Math.min(start, el.value.length))
      el.setSelectionRange(s, Math.max(s, Math.min(end, el.value.length)))
    }
  }, [draft, selectionSeq, textareaRef])

  useLayoutEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = 'auto'
    const measured = el.scrollHeight
    const clamped = Math.max(COMPOSER_MIN_HEIGHT, Math.min(COMPOSER_MAX_HEIGHT, measured || COMPOSER_MIN_HEIGHT))
    el.style.height = `${clamped}px`
    el.style.overflowY = measured > COMPOSER_MAX_HEIGHT ? 'auto' : 'hidden'
  }, [draft, sessionId, textareaRef])

  const mentionPool = useMemo(
    () => (activeGroup ? activeGroupMembers : activeBot ? [activeBot] : bots),
    [activeGroup, activeGroupMembers, activeBot, bots],
  )

  const filteredMentions = useMemo(() => {
    const matched = mentionPool.filter((b) => (mentionQuery == null ? true : b.display_name.toLowerCase().includes(mentionQuery)))
    const recency = new Map(recentMentionIds.map((id, idx) => [id, idx]))
    return [...matched].sort((a, b) => {
      const ra = recency.get(a.bot_id)
      const rb = recency.get(b.bot_id)
      if (ra !== undefined && rb !== undefined) return ra - rb
      if (ra !== undefined) return -1
      if (rb !== undefined) return 1
      return 0
    })
  }, [mentionPool, mentionQuery, recentMentionIds])

  const recentMentionSplitIndex = useMemo(() => {
    if (recentMentionIds.length === 0) return -1
    const set = new Set(recentMentionIds)
    let last = -1
    filteredMentions.forEach((b, idx) => {
      if (set.has(b.bot_id)) last = idx
    })
    return last >= 0 && last < filteredMentions.length - 1 ? last : -1
  }, [filteredMentions, recentMentionIds])

  const pathOptions: PathOption[] = useMemo(() => {
    if (pathQuery === null) return []
    if (workspace.kind === 'unbound') return [{ kind: 'bind_workspace', id: '__bind_workspace__' }]
    const q = pathQuery.trim().toLowerCase()
    const matching: PathOption[] = observedWorkspacePaths
      .filter((p) => (q ? p.toLowerCase().includes(q) : true))
      .map((path) => ({ kind: 'path', id: path, path }))
    if (q && !matching.some((m) => m.kind === 'path' && m.path.toLowerCase() === q)) {
      matching.push({ kind: 'path', id: pathQuery.trim(), path: pathQuery.trim() })
    }
    return matching
  }, [pathQuery, workspace.kind, observedWorkspacePaths])

  const filteredSlashCommands = useMemo(() => {
    if (slashQuery === null) return []
    const q = slashQuery.trim().toLowerCase()
    const matched = slashCommands.filter((c) => {
      if (!q) return true
      return (
        c.command.toLowerCase().includes(q) ||
        c.description.toLowerCase().includes(q)
      )
    })
    const builtins = matched.filter((c) => c.source === 'builtin')
    const customs = matched.filter((c) => c.source !== 'builtin')
    const ordered = [...builtins, ...customs]
    if (!q) return ordered
    return [...ordered].sort((a, b) => {
      const aCmd = a.command.toLowerCase().includes(q) ? 0 : 1
      const bCmd = b.command.toLowerCase().includes(q) ? 0 : 1
      return aCmd - bCmd
    })
  }, [slashQuery, slashCommands])

  const updateDraft = (val: string) => {
    if (!sessionId) return
    onVoiceDraftEdited(sessionId)
    resetPromptHistoryCursor(sessionId)
    setSessionDraft(sessionId, val)
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(val)
    const hashMatch = /(?:^|\s)#([^\s]*)$/.exec(val)
    const slashMatch = /(?:^|\s)\/([^\s]*)$/.exec(val)
    setMentionQuery(atMatch ? atMatch[1].toLowerCase() : null)
    setPathQuery(hashMatch ? hashMatch[1] : null)
    setSlashQuery(!atMatch && !hashMatch && slashMatch ? slashMatch[1].toLowerCase() : null)
  }

  const defaultEpochScope = (): EpochRotationScope => {
    if (activeGroup) return { kind: 'whole_room' }
    if (activeBotId) return { kind: 'single_bot', bot_id: activeBotId }
    return bots[0] ? { kind: 'single_bot', bot_id: bots[0].bot_id } : { kind: 'whole_room' }
  }

  const executeBuiltinNewSlash = async (targetSessionId: SessionId, rawArgs: string) => {
    const st = useAppStore.getState()
    const defaultPolicyMode: EpochInheritMode =
      (st.contextEpochsBySession[targetSessionId]?.policyEffective ?? st.globalContextEpochPolicy).default_inherit_mode ?? 'handoff_capsule'
    const trimmed = rawArgs.trim()
    let inheritMode: EpochInheritMode = defaultPolicyMode
    let modeExplicit = false
    let scope: EpochRotationScope = defaultEpochScope()
    let rest = trimmed
    if (/^clean(?:\s|$)/i.test(rest)) {
      inheritMode = 'clean_slate'
      modeExplicit = true
      rest = rest.replace(/^clean\s*/i, '').trim()
    } else if (/^memory(?:\s|$)/i.test(rest)) {
      inheritMode = 'memory_only'
      modeExplicit = true
      rest = rest.replace(/^memory\s*/i, '').trim()
    }
    if (/(?:^|\s)@\S+/.test(rest)) {
      const pool = activeGroup ? activeGroupMembers : activeBot ? [activeBot] : bots
      const sortedByName = [...pool].filter((b) => b.display_name.trim().length > 0).sort((a, b) => b.display_name.length - a.display_name.length)
      const matchedIds: BotId[] = []
      const unmatchedTokens: string[] = []
      let working = rest
      // Match longest display_name case-insensitively first (handles multi-word display names cleanly)
      for (const bot of sortedByName) {
        const escaped = bot.display_name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
        const re = new RegExp(`(^|\\s)@${escaped}(?=$|\\s)`, 'gi')
        if (re.test(working)) {
          if (!matchedIds.includes(bot.bot_id)) matchedIds.push(bot.bot_id)
          working = working.replace(re, '$1').trim()
        }
      }
      // Match remaining @tokens case-insensitively against bot_id or display_name; reject unknown @mentions fail-closed
      const tokenMatches = [...working.matchAll(/(?:^|\s)@([^\s]+)/g)]
      for (const m of tokenMatches) {
        const tok = m[1]
        const lower = tok.toLowerCase()
        const hit = pool.find((b) => b.bot_id.toLowerCase() === lower || b.display_name.toLowerCase() === lower)
        if (hit) {
          if (!matchedIds.includes(hit.bot_id)) matchedIds.push(hit.bot_id)
          const esc = tok.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
          working = working.replace(new RegExp(`(^|\\s)@${esc}(?=$|\\s)`, 'gi'), '$1').trim()
        } else {
          unmatchedTokens.push(`@${tok}`)
        }
      }
      if (unmatchedTokens.length > 0 || matchedIds.length === 0) {
        toastError(t('contextSegment.slashUnknownMember', { mention: unmatchedTokens[0] ?? '@' }))
        return
      }
      scope = matchedIds.length === 1 ? { kind: 'single_bot', bot_id: matchedIds[0] } : { kind: 'selected_bots', bot_ids: matchedIds }
      rest = working
      if (!modeExplicit) {
        if (/^clean(?:\s|$)/i.test(rest)) {
          inheritMode = 'clean_slate'
          rest = rest.replace(/^clean\s*/i, '').trim()
        } else if (/^memory(?:\s|$)/i.test(rest)) {
          inheritMode = 'memory_only'
          rest = rest.replace(/^memory\s*/i, '').trim()
        }
      }
    }
    const focusHint = inheritMode === 'handoff_capsule' && rest.length > 0 ? rest : null
    await rotateContextEpoch({ sessionId: targetSessionId, scope, inheritMode, focusHint, triggerSource: 'slash_command' })
  }

  const completeSlashCommand = (entry: SlashCommandEntry) => {
    if (!sessionId) return
    const currentDraft = useAppStore.getState().draftsBySession[sessionId] ?? draft
    const triggerRe = /(^|\s)\/([^\s]*)$/
    const match = triggerRe.exec(currentDraft)
    const preservedPrefix = match
      ? currentDraft.slice(0, match.index + match[1].length)
      : currentDraft
    const nextValue = `${preservedPrefix}${entry.command} `
    setSlashQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
    restoreFocusRef.current = true
    pendingSelRef.current = { start: nextValue.length, end: nextValue.length }
    savedSelRef.current = { start: nextValue.length, end: nextValue.length }
    updateDraft(nextValue)
    setSelectionSeq((n) => n + 1)
    textareaRef.current?.focus()
  }

  const pickSlashCommand = async (entry: SlashCommandEntry) => {
    if (!sessionId) return
    const targetSessionId = sessionId
    const currentDraft = useAppStore.getState().draftsBySession[targetSessionId] ?? draft
    const triggerRe = /(^|\s)\/([^\s]*)$/
    const match = triggerRe.exec(currentDraft)
    const preservedPrefix = match
      ? currentDraft.slice(0, match.index + match[1].length)
      : currentDraft

    setSlashQuery(null)
    setPopoverIndexState({ key: '', index: 0 })

    if (entry.source === 'builtin') {
      if (entry.command === '/clear') {
        const hasExtraText = preservedPrefix.trim().length > 0 || pastedSnippets.length > 0 || attachments.length > 0 || hasSendableRichAttachments
        updateDraft('')
        if (!hasExtraText) {
          await rotateContextEpoch({ sessionId: targetSessionId, scope: defaultEpochScope(), inheritMode: 'handoff_capsule', triggerSource: 'slash_command' })
        }
        textareaRef.current?.focus()
        return
      }
      if (entry.command === '/new') {
        updateDraft(preservedPrefix.trimEnd())
        await executeBuiltinNewSlash(targetSessionId, '')
        textareaRef.current?.focus()
        return
      }
      if (entry.command === '/epochs') {
        updateDraft(preservedPrefix.trimEnd())
        setContextEpochDrawerOpen(targetSessionId, true)
        return
      }
      if (entry.command === '/model') {
        updateDraft(preservedPrefix.trimEnd())
        onBackendPopoverOpenChange(true)
        return
      }
      if (entry.command === '/compact') {
        updateDraft(preservedPrefix.trimEnd())
        await compactSessionContext(targetSessionId, null)
        textareaRef.current?.focus()
        return
      }
    }

    const expanded = await expandSlashCommand({
      workspaceScopeId,
      botId: activeBotId,
      command: entry.command,
      rawArguments: '',
    })
    if (expanded == null) return
    // Discard stale expansion if the user switched sessions while awaiting.
    if (useAppStore.getState().activeSessionId !== targetSessionId) return

    // Never silently clobber already-entered body text or text typed while awaiting.
    const liveDraft = useAppStore.getState().draftsBySession[targetSessionId] ?? ''
    const prefix = preservedPrefix.trimEnd()
    let nextValue: string
    if (liveDraft === currentDraft) {
      nextValue = prefix.length > 0 ? `${prefix}\n\n${expanded}` : expanded
    } else if (liveDraft.startsWith(currentDraft)) {
      const typedWhileWaiting = liveDraft.slice(currentDraft.length)
      const base = prefix.length > 0 ? `${prefix}\n\n${expanded}` : expanded
      nextValue =
        typedWhileWaiting.trim().length > 0
          ? `${base}${typedWhileWaiting.startsWith(' ') || typedWhileWaiting.startsWith('\n') ? typedWhileWaiting : ` ${typedWhileWaiting}`}`
          : base
    } else {
      const liveTrimmed = liveDraft.trimEnd()
      nextValue = liveTrimmed.length > 0 ? `${liveTrimmed}\n\n${expanded}` : expanded
    }
    resetPromptHistoryCursor(targetSessionId)
    setSessionDraft(targetSessionId, nextValue)
    textareaRef.current?.focus()
  }

  const insertMention = (botId: BotId, name: string) => {
    const replaced = draft.replace(/@[^\s]*$/, `@${name} `)
    updateDraft(replaced === draft ? `${draft}@${name} ` : replaced)
    setSelectedMentions((prev) => (prev.includes(botId) ? prev : [...prev, botId]))
    recordMentionUse(botId)
    setMentionQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
    textareaRef.current?.focus()
  }

  const insertPathRef = (path: string) => {
    if (!sessionId) return
    const replaced = draft.replace(/#[^\s]*$/, `#${path} `)
    updateDraft(replaced === draft ? `${draft}#${path} ` : replaced)
    addAttachment(sessionId, { kind: 'file_ref', display_path: path, mime_type: null, byte_len: 0 })
    setPathQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
    textareaRef.current?.focus()
  }

  const applyEdit = (edit: TextEditResult, focusTextarea = false) => {
    if (focusTextarea) restoreFocusRef.current = true
    pendingSelRef.current = { start: edit.selectionStart, end: edit.selectionEnd }
    savedSelRef.current = { start: edit.selectionStart, end: edit.selectionEnd }
    updateDraft(edit.value)
    setSelectionSeq((n) => n + 1)
  }

  const submitSend = async () => {
    const composedText =
      pastedSnippets.length > 0 ? composeOutgoingMessage(draft, pastedSnippets) : draft.trim()
    const clearSlashMatch = /^\/clear(?:\s+([\s\S]*))?$/i.exec(draft.trim())
    if (sessionId && clearSlashMatch) {
      const rawClearArgs = (clearSlashMatch[1] ?? '').trim()
      const isCleanArg = /^clean$/i.test(rawClearArgs)
      const isMemoryArg = /^memory$/i.test(rawClearArgs)
      const hasUnsupportedExtra =
        (rawClearArgs.length > 0 && !isCleanArg && !isMemoryArg) ||
        attachments.length > 0 ||
        hasSendableRichAttachments ||
        pastedSnippets.length > 0
      setSlashQuery(null)
      setPopoverIndexState({ key: '', index: 0 })
      updateDraft('')
      if (!hasUnsupportedExtra) {
        const inheritMode = isCleanArg
          ? 'clean_slate'
          : isMemoryArg
            ? 'memory_only'
            : 'handoff_capsule'
        await rotateContextEpoch({ sessionId, scope: defaultEpochScope(), inheritMode, triggerSource: 'slash_command' })
      }
      textareaRef.current?.focus()
      return
    }
    if (sessionId && attachments.length === 0 && !hasSendableRichAttachments && pastedSnippets.length === 0) {
      const slashMatch = /^\/(new|epochs|compact|model)(?:\s+([\s\S]*))?$/i.exec(composedText)
      if (slashMatch) {
        const cmd = slashMatch[1].toLowerCase()
        const rawArgs = (slashMatch[2] ?? '').trim()
        setSlashQuery(null)
        setPopoverIndexState({ key: '', index: 0 })
        if (cmd === 'new') {
          updateDraft('')
          await executeBuiltinNewSlash(sessionId, rawArgs)
          textareaRef.current?.focus()
          return
        }
        if (cmd === 'epochs') {
          updateDraft('')
          setContextEpochDrawerOpen(sessionId, true)
          return
        }
        if (cmd === 'compact') {
          updateDraft('')
          await compactSessionContext(sessionId, rawArgs || null)
          textareaRef.current?.focus()
          return
        }
        if (cmd === 'model') {
          updateDraft('')
          onBackendPopoverOpenChange(true)
          return
        }
      }
    }
    const byteLen = utf8Encoder.encode(composedText).byteLength
    if (byteLen > MAX_SEND_MESSAGE_TEXT_BYTES) {
      toastError(
        t('chat.messageTooLargeNotice', {
          size: formatBytes(byteLen),
          max: '16 KiB',
        }),
      )
      return
    }
    dismissVoicePolish()
    const validBotById = new Map(mentionPool.map((b) => [b.bot_id, b]))
    const parsedMentions = extractMentionedBotIds(composedText, mentionPool)
    const retainedSelected = selectedMentions.filter((m) => {
      const bot = validBotById.get(m)
      return Boolean(bot && hasMentionToken(composedText, bot.display_name))
    })
    const mentions: BotId[] = []
    for (const id of [...retainedSelected, ...parsedMentions]) {
      if (!mentions.includes(id)) mentions.push(id)
    }
    setSelectedMentions([])
    setMentionQuery(null)
    setPathQuery(null)
    setSlashQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
    setExpandedPasteIds(() => ({}))
    await onSend(undefined, mentions)
  }

  const handleDirectSteerOrQueue = async (
    mode: 'live_steer' | 'cancel_and_requeue' | 'queue',
  ) => {
    if (!sessionId || !hasSteerablePlainDraft || steerInFlight) return
    dismissVoicePolish()
    const validBotById = new Map(mentionPool.map((b) => [b.bot_id, b]))
    const parsedMentions = extractMentionedBotIds(trimmedDraft, mentionPool)
    const retainedSelected = selectedMentions.filter((m) => {
      const bot = validBotById.get(m)
      return Boolean(bot && hasMentionToken(trimmedDraft, bot.display_name))
    })
    const mentions: BotId[] = []
    for (const id of [...retainedSelected, ...parsedMentions]) {
      if (!mentions.includes(id)) mentions.push(id)
    }
    setSelectedMentions([])
    setMentionQuery(null)
    setPathQuery(null)
    setSlashQuery(null)
    setPopoverIndexState({ key: '', index: 0 })
    const item = enqueueComposerMessage(sessionId, trimmedDraft, mentions)
    if (!item) return
    if (mode === 'live_steer') {
      const turnId =
        useAppStore.getState().liveTurns[sessionId]?.turn_id ??
        liveTurn?.turn_id ??
        resolveActiveTurnIdForCancel(useAppStore.getState(), sessionId)
      if (turnId) {
        await steerActiveTurn(sessionId, turnId, item.text, { queueItemId: item.id })
      }
    } else if (mode === 'cancel_and_requeue') {
      await interruptAndRequeueQueued(sessionId, item.id)
    }
    textareaRef.current?.focus()
  }

  const activeMentionIdx = filteredMentions.length > 0 ? Math.min(popoverActiveIndex, filteredMentions.length - 1) : -1
  const activePathIdx = pathOptions.length > 0 ? Math.min(popoverActiveIndex, pathOptions.length - 1) : -1
  const activeSlashIdx = filteredSlashCommands.length > 0 ? Math.min(popoverActiveIndex, filteredSlashCommands.length - 1) : -1
  const activeDescendantId =
    mentionQuery !== null && activeMentionIdx >= 0
      ? `mention-opt-${activeMentionIdx}`
      : pathQuery !== null && activePathIdx >= 0
        ? `path-opt-${activePathIdx}`
        : slashQuery !== null && activeSlashIdx >= 0
          ? `slash-opt-${activeSlashIdx}`
          : undefined

  return (
    <>
      {sessionId && (
        <ComposerQueueBar
          items={queuedMessages}
          isStreaming={liveTurnActive}
          steerCapability={steerCapability}
          steerInFlight={steerInFlight}
          lastSteerOutcome={lastSteerOutcome}
          hasDraft={draft.trim().length > 0 || attachments.length > 0 || richAttachments.length > 0 || pastedSnippets.length > 0}
          hasStashedDraft={Boolean(stashedDraft) || hasStashedMedia}
          onEdit={(id) => {
            editQueuedMessage(sessionId, id)
            textareaRef.current?.focus()
          }}
          onRemove={(id) => removeQueuedMessage(sessionId, id)}
          onLiveSteer={(id) => {
            const target = queuedMessages.find((m) => m.id === id)
            const turnId =
              liveTurn?.turn_id ?? resolveActiveTurnIdForCancel(useAppStore.getState(), sessionId)
            if (target && turnId) {
              void steerActiveTurn(sessionId, turnId, target.text, { queueItemId: target.id })
            }
          }}
          onInterruptAndRequeue={(id) => void interruptAndRequeueQueued(sessionId, id)}
          onInterrupt={() => void cancelActiveTurn(sessionId)}
          onDismissSteerOutcome={() => dismissSteerOutcome(sessionId)}
          onToggleStash={() => {
            toggleStashDraft(sessionId)
            textareaRef.current?.focus()
          }}
        />
      )}

      {!hasReadyEngine && (
        <div
          role="status"
          data-slot="no-engine-guidance"
          className="mx-auto mb-1.5 flex w-full items-center justify-between gap-2 rounded-[var(--r-card)] bg-inset px-3 py-1.5 text-[12px] text-ink-2 ring-1 ring-line-soft"
          style={{ maxWidth: 'var(--col-w)' }}
        >
          <span className="truncate">{t('chat.noEngineReadyHint')}</span>
          <button
            type="button"
            data-no-engine-configure-btn
            onClick={() => {
              useAppStore.getState().setEnginesActiveTab('engines')
              setActiveView('usage')
            }}
            className="hx-focus shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
          >
            {t('chat.configureEnginesCta')}
          </button>
        </div>
      )}

      <ComposerVoicePolishCapsule
        sessionId={sessionId}
        onAfterToggle={(sel) => {
          restoreFocusRef.current = true
          pendingSelRef.current = { start: sel.selectionStart, end: sel.selectionEnd }
          savedSelRef.current = { start: sel.selectionStart, end: sel.selectionEnd }
          setSelectionSeq((n) => n + 1)
        }}
      />

      <EpochConfirmBanner
        sessionId={sessionId}
        isGroupChat={Boolean(activeGroup)}
        activeGroupMembers={activeGroupMembers}
        bots={bots}
        onSendNormalMessage={(text) => onSend(text, [])}
      />

      <div
        data-composer
        data-hex-drop="composer"
        data-hex-session-id={sessionId ?? ''}
        className="@container composer-box relative mx-auto flex w-full flex-col gap-2 rounded-[18px] bg-surface p-2.5 @[380px]:p-3 shadow-[var(--shadow-raised)]"
        style={{ maxWidth: 'var(--col-w)' }}
      >
        {mentionQuery !== null && (
          <ComposerMentionPopover
            filteredMentions={filteredMentions}
            activeMentionIdx={activeMentionIdx}
            recentMentionSplitIndex={recentMentionSplitIndex}
            onHover={setPopoverActiveIndex}
            onPick={insertMention}
          />
        )}

        {pathQuery !== null && (
          <ComposerPathPopover
            workspace={workspace}
            isTauriMode={isTauriMode}
            pathOptions={pathOptions}
            activePathIdx={activePathIdx}
            onHover={setPopoverActiveIndex}
            onBindWorkspace={() => {
              setPathQuery(null)
              void pickAndBindWorkspace(sessionId).then(() => textareaRef.current?.focus())
            }}
            onPickPath={insertPathRef}
          />
        )}

        {slashQuery !== null && (
          <ComposerSlashPopover
            commands={filteredSlashCommands}
            activeIdx={activeSlashIdx}
            onHover={setPopoverActiveIndex}
            onPick={(entry) => void pickSlashCommand(entry)}
            onManageCustom={() => {
              setSlashQuery(null)
              openSettingsOnTab('skills')
            }}
          />
        )}

        {sessionId && activeReplyTo && <QuickReplyBar replyTo={activeReplyTo} onClear={() => setReplyTo(sessionId, null)} />}

        {sessionId && (
          <ComposerAttachmentTray
            attachments={richAttachments}
            activeMediaBatchId={activeMediaBatchId}
            rejectedNotices={rejectedNotices}
            onRemove={(id) => removeRichAttachment(sessionId, id)}
            onReattachMissing={(att) => onOpenFilePicker(att.kind === 'folder')}
            onPreviewText={openVirtualPreviewFile}
            onCancelMediaBatch={() => void cancelActiveMediaBatch()}
            onDismissRejection={(id) => dismissRejectedAttachment(sessionId, id)}
          />
        )}

        <DraftConflictMergeBar sessionId={sessionId} />

        {isOverMessageByteLimit && pastedSnippets.length === 0 && (
          <div
            role="status"
            data-slot="composer-over-budget-banner"
            className="hx-enter-subtle flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-1.5 text-[11.5px] text-orange-ink ring-1 ring-line-soft"
          >
            <span className="min-w-0 flex-1">
              {t('chat.messageTooLargeNotice', {
                size: formatBytes(composedTextBytes),
                max: '16 KiB',
              })}
            </span>
            <button
              type="button"
              data-composer-over-budget-attach
              onClick={() => onOpenFilePicker(false)}
              className="hx-focus shrink-0 cursor-pointer rounded-[var(--r-xs)] bg-surface px-2 py-0.5 text-[11px] font-medium text-ink ring-1 ring-line hover:bg-hover"
            >
              {t('chat.pasteImportViaPlus')}
            </button>
          </div>
        )}

        {draftSaveWarning && (
          <div
            role="status"
            data-slot="draft-save-warning"
            data-draft-warning-code={draftSaveWarning.code}
            className="hx-enter-subtle flex items-center gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
          >
            <span className="min-w-0 flex-1">
              {t(draftSaveWarning.messageKey, {
                maxSize: draftSaveWarning.maxBytes != null ? formatBytes(draftSaveWarning.maxBytes) : undefined,
                maxCount: draftSaveWarning.maxAttachments,
              })}
            </span>
          </div>
        )}

        {attachments.length > 0 && (
          <div className="flex flex-col gap-1.5" data-slot="composer-attachments">
            {attachments.map((att, idx) => (
              <AttachmentCard
                key={idx}
                attachment={att}
                onRemove={sessionId ? () => removeAttachment(sessionId, idx) : undefined}
                onOpenFile={onOpenFileInIde}
              />
            ))}
          </div>
        )}

        <ComposerPasteCapsules
          snippets={pastedSnippets}
          totalComposedBytes={composedPasteBytes}
          maxTextBytes={MAX_SEND_MESSAGE_TEXT_BYTES}
          isTauriMode={isTauriMode}
          expandedIds={expandedPasteIds}
          onTogglePreview={(id) => setExpandedPasteIds((prev) => ({ ...prev, [id]: !prev[id] }))}
          onExpandIntoDraft={(snippet) => {
            if (!sessionId) return
            const el = textareaRef.current
            const cursor = el ? { start: el.selectionStart ?? draft.length, end: el.selectionEnd ?? draft.length } : savedSelRef.current
            removePastedSnippet(sessionId, snippet.id)
            setExpandedPasteIds((prev) => {
              const next = { ...prev }
              delete next[snippet.id]
              return next
            })
            applyEdit(expandSnippetIntoDraft(draft, snippet.text, cursor?.start, cursor?.end), true)
          }}
          onConvertToAttachment={(snippet) => {
            if (!sessionId) return
            const targetSessionId = sessionId
            const inflightKey = `${targetSessionId}:${snippet.id}`
            if (convertingPasteIdsRef.current.has(inflightKey)) return
            convertingPasteIdsRef.current.add(inflightKey)
            const beforeIds = new Set(
              (useAppStore.getState().richAttachmentsBySession[targetSessionId] ?? []).map((a) => a.id),
            )
            const ext = snippet.isCode ? 'txt' : 'md'
            const fileName = `pasted-${snippet.id.slice(-6)}.${ext}`
            const file = new File([snippet.text], fileName, { type: 'text/plain' })
            void Promise.resolve()
              .then(() => onIngestCandidates([{ kind: 'file', file }]))
              .then(() => {
                const accepted = (useAppStore.getState().richAttachmentsBySession[targetSessionId] ?? []).some(
                  (a) => !beforeIds.has(a.id),
                )
                if (!accepted) return
                removePastedSnippet(targetSessionId, snippet.id)
                setExpandedPasteIds((prev) => {
                  const next = { ...prev }
                  delete next[snippet.id]
                  return next
                })
              })
              .catch(() => {
                // Preserve pasted snippet intact on ingestion failure.
              })
              .finally(() => {
                convertingPasteIdsRef.current.delete(inflightKey)
              })
          }}
          onImportViaPicker={() => onOpenFilePicker(false)}
          onRemove={(id) => {
            if (!sessionId) return
            removePastedSnippet(sessionId, id)
            setExpandedPasteIds((prev) => {
              const next = { ...prev }
              delete next[id]
              return next
            })
          }}
        />

        {sessionId && (
          <DiffAnnotationChips
            items={pendingDiffAnnotations}
            onRemove={(id) => removeDiffAnnotation(sessionId, id)}
          />
        )}

        <textarea
          ref={textareaRef}
          data-composer-input
          rows={2}
          value={draft}
          aria-activedescendant={activeDescendantId}
          onChange={(e) => updateDraft(e.target.value)}
          onBlur={() => {
            if (sessionId) void flushPendingDraftSave(sessionId)
          }}
          onSelect={(e) => {
            savedSelRef.current = { start: e.currentTarget.selectionStart ?? 0, end: e.currentTarget.selectionEnd ?? 0 }
          }}
          onPaste={(e) => {
            if (!sessionId) return
            const pastedImages = extractClipboardImages(e.clipboardData)
            if (pastedImages.length > 0) {
              e.preventDefault()
              if (isTauriMode) void pasteNativeComposerImage(sessionId)
              else void onIngestCandidates(collectFromFileList(pastedImages))
              return
            }
            const pasted = e.clipboardData?.getData('text/plain') ?? ''
            if (!pasted || !shouldCollapsePaste(pasted)) return
            e.preventDefault()
            const { normalized, lineCount, charCount } = getPasteMetrics(pasted)
            addPastedSnippet(sessionId, {
              id: `paste-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
              text: normalized,
              lineCount,
              charCount,
              isCode: isLikelyCodeSnippet(normalized),
              createdAt: Date.now(),
            })
          }}
          onKeyDown={(e) => {
            if (isComposingEvent(e)) return
            if (mentionQuery !== null) {
              if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setMentionQuery(null); return }
              if (e.key === 'ArrowDown') { e.preventDefault(); if (filteredMentions.length) setPopoverActiveIndex((i) => (i + 1) % filteredMentions.length); return }
              if (e.key === 'ArrowUp') { e.preventDefault(); if (filteredMentions.length) setPopoverActiveIndex((i) => (i - 1 + filteredMentions.length) % filteredMentions.length); return }
              if (e.key === 'Enter' || e.key === 'Tab') {
                const picked = activeMentionIdx >= 0 ? filteredMentions[activeMentionIdx] : null
                if (picked) {
                  e.preventDefault()
                  insertMention(picked.bot_id, picked.display_name)
                  return
                }
                setMentionQuery(null)
                if (e.key === 'Tab') { e.preventDefault(); return }
              }
            }
            if (pathQuery !== null) {
              if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setPathQuery(null); return }
              if (e.key === 'ArrowDown') { e.preventDefault(); if (pathOptions.length) setPopoverActiveIndex((i) => (i + 1) % pathOptions.length); return }
              if (e.key === 'ArrowUp') { e.preventDefault(); if (pathOptions.length) setPopoverActiveIndex((i) => (i - 1 + pathOptions.length) % pathOptions.length); return }
              if (e.key === 'Enter' || e.key === 'Tab') {
                e.preventDefault()
                const picked = activePathIdx >= 0 ? pathOptions[activePathIdx] : null
                if (picked?.kind === 'bind_workspace') { setPathQuery(null); void pickAndBindWorkspace(sessionId).then(() => textareaRef.current?.focus()) }
                else if (picked?.kind === 'path') insertPathRef(picked.path)
                else setPathQuery(null)
                return
              }
            }
            if (slashQuery !== null) {
              if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setSlashQuery(null); textareaRef.current?.focus(); return }
              if (e.key === 'ArrowDown') { e.preventDefault(); if (filteredSlashCommands.length) setPopoverActiveIndex((i) => (i + 1) % filteredSlashCommands.length); return }
              if (e.key === 'ArrowUp') { e.preventDefault(); if (filteredSlashCommands.length) setPopoverActiveIndex((i) => (i - 1 + filteredSlashCommands.length) % filteredSlashCommands.length); return }
              if (e.key === 'Tab') {
                const picked = activeSlashIdx >= 0 ? filteredSlashCommands[activeSlashIdx] : null
                e.preventDefault()
                if (picked) {
                  completeSlashCommand(picked)
                } else {
                  setSlashQuery(null)
                }
                return
              }
              if (e.key === 'Enter') {
                const picked = activeSlashIdx >= 0 ? filteredSlashCommands[activeSlashIdx] : null
                if (picked) {
                  e.preventDefault()
                  void pickSlashCommand(picked)
                  return
                }
                setSlashQuery(null)
              }
            }
            if (sessionId && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) {
              const cursorActive = (useAppStore.getState().promptHistoryCursorBySession[sessionId] ?? -1) >= 0
              if (draft.length === 0 || cursorActive) {
                if (navigatePromptHistory(sessionId, e.key === 'ArrowUp' ? 'up' : 'down') !== null) {
                  e.preventDefault()
                  return
                }
              }
            }
            const selStart = e.currentTarget.selectionStart ?? draft.length
            const selEnd = e.currentTarget.selectionEnd ?? draft.length
            const hasMod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey
            if (hasMod && !e.altKey && !e.shiftKey) {
              const k = e.key.toLowerCase()
              if (k === 'z' && sessionId) {
                const reverted = revertVoicePolishToRaw(sessionId)
                if (reverted) {
                  e.preventDefault()
                  e.stopPropagation()
                  restoreFocusRef.current = true
                  pendingSelRef.current = { start: reverted.selectionStart, end: reverted.selectionEnd }
                  savedSelRef.current = { start: reverted.selectionStart, end: reverted.selectionEnd }
                  setSelectionSeq((n) => n + 1)
                  return
                }
              }
              if (k === 'b') { e.preventDefault(); e.stopPropagation(); applyEdit(toggleWrapSelection(draft, selStart, selEnd, '**')); return }
              if (k === 'i') { e.preventDefault(); e.stopPropagation(); applyEdit(toggleWrapSelection(draft, selStart, selEnd, '*')); return }
              if (k === 'e') { e.preventDefault(); e.stopPropagation(); applyEdit(toggleCodeFormatting(draft, selStart, selEnd)); return }
            }
            if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey && !e.altKey) {
              const fenceEdit = tryAutoCompleteCodeFenceOnEnter(draft, selStart, selEnd)
              if (fenceEdit) { e.preventDefault(); applyEdit(fenceEdit); return }
            }
            if (e.key === 'Enter') {
              if (hasMod && !e.altKey && !e.shiftKey && sendShortcutMode === 'enter' && hasSteerablePlainDraft) {
                if (steerCapability === 'active_tool_boundary' || steerCapability === 'overlapping_prompt') {
                  e.preventDefault()
                  void handleDirectSteerOrQueue('live_steer')
                  return
                }
                if (steerCapability === 'cancel_and_requeue') {
                  e.preventDefault()
                  void handleDirectSteerOrQueue('cancel_and_requeue')
                  return
                }
              }
              const shouldSubmit = sendShortcutMode === 'cmd_enter' ? Boolean(hasMod && !e.altKey && !e.shiftKey) : !e.shiftKey && !e.altKey
              if (shouldSubmit) { e.preventDefault(); void submitSend() }
            }
          }}
          placeholder={t('chat.composerPlaceholder')}
          aria-label={t('chat.composerPlaceholder')}
          className="w-full resize-none border-0 bg-transparent text-[14px] leading-[1.55] text-ink outline-none placeholder:text-ink-3"
        />

        <ComposerVoiceBar
          sessionId={sessionId}
          textareaRef={textareaRef}
          savedSelRef={savedSelRef}
          onInsertApplied={(sel) => {
            restoreFocusRef.current = true
            pendingSelRef.current = { start: sel.selectionStart, end: sel.selectionEnd }
            savedSelRef.current = { start: sel.selectionStart, end: sel.selectionEnd }
            setSelectionSeq((n) => n + 1)
          }}
        />

        {/* Strict 1:1 Single-Row Bottom Toolbar */}
        <div className="flex min-h-[34px] flex-nowrap items-center justify-between gap-1.5 border-t border-line-soft/80 pt-1.5" data-slot="composer-bottom-bar">
          <div className="flex min-w-0 flex-1 flex-nowrap items-center gap-1 overflow-hidden">
            <button
              type="button"
              data-slot="icon-button"
              data-composer-attach-btn
              aria-label={t('attachments.directPickTooltip')}
              title={t('attachments.directPickTooltip')}
              onClick={(e) => onOpenFilePicker(e.shiftKey)}
              onContextMenu={(e) => { e.preventDefault(); onOpenFilePicker(true) }}
              className="hx-focus inline-flex size-[26px] shrink-0 cursor-pointer items-center justify-center rounded-[7px] bg-canvas/75 text-ink-2 transition-colors hover:bg-hover-2 hover:text-ink"
            >
              <Plus className="size-3.5" />
            </button>

            {activeGroup && !focusedGroupBot ? (
              <GroupMemberRoutesCapsule
                group={activeGroup}
                members={activeGroupMembers}
                backends={backends}
                fallbackChains={fallbackChains}
                strictAppliedEffort={isTauriMode}
              />
            ) : (
              <UnifiedModelPickerPopover
                sessionId={sessionId}
                contextBotId={focusedGroupBot?.bot_id ?? null}
                backends={backends}
                activeBackend={activeBackend}
                activeModel={activeModel}
                liveTurnActive={liveTurnActive}
                open={backendPopoverOpen}
                onOpenChange={onBackendPopoverOpenChange}
                onCloseAutoFocus={onPopoverCloseAutoFocus}
                onSelect={onBackendSelect}
              />
            )}

            {activeGroup && sessionId && (
              <GroupReplyTargetControl
                members={activeGroupMembers}
                target={groupReplyTarget}
                routingMode={activeGroup.policy.routing_mode}
                onChange={(next) => setGroupReplyTarget(sessionId, next)}
              />
            )}

            {sessionId && (
              <PermissionShieldControl
                mode={permissionMode}
                readOnlyBot={isReadOnlyBot}
                onChange={(mode) => void setSessionPermissionMode(sessionId, mode)}
              />
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1">
            {sessionId && (
              <ContextRingTrigger
                sessionId={sessionId}
                workspaceKey={workspace.kind !== 'unbound' ? workspace.scope_id : 'unbound'}
                usage={contextUsage}
                activeGroup={activeGroup}
                activeGroupMembers={activeGroupMembers}
                activeBackend={activeBackend}
                hideCompactButton={Boolean(isColdStart && workspace.kind === 'unbound')}
                onCompact={(hint) => compactSessionContext(sessionId, hint)}
                onHandoff={(hint) => handoffSession(sessionId, hint)}
              />
            )}

            <ComposerVoiceMicTrigger
              sessionId={sessionId}
              onOpenVoiceSettings={() => openSettingsOnTab('voice')}
              onFocusComposer={() => textareaRef.current?.focus()}
            />

            {liveTurnActive ? (
              <div className="flex shrink-0 items-center gap-1">
                {hasSteerablePlainDraft &&
                  (steerCapability === 'active_tool_boundary' || steerCapability === 'overlapping_prompt') && (
                    <button
                      type="button"
                      data-composer-live-steer-btn=""
                      data-steer-action="live_steer"
                      disabled={steerInFlight}
                      aria-label={t('composerQueue.liveSteer')}
                      title={
                        sendShortcutMode === 'enter'
                          ? t('composerQueue.directSteerTooltip', { shortcut: mac ? '⌘↩' : 'Ctrl+↩' })
                          : t('composerQueue.liveSteer')
                      }
                      onClick={() => void handleDirectSteerOrQueue('live_steer')}
                      className="hx-focus hx-press inline-flex size-8 shrink-0 cursor-pointer items-center justify-center gap-1 rounded-full bg-hover-2 text-[12px] font-medium text-ink ring-1 ring-line-strong transition-colors hover:bg-hover disabled:cursor-default disabled:opacity-45 @[380px]:w-auto @[380px]:px-2.5"
                    >
                      <Zap className="size-3.5 shrink-0" aria-hidden="true" />
                      <span className="hidden whitespace-nowrap @[380px]:inline">
                        {t('composerQueue.liveSteer')}
                      </span>
                    </button>
                  )}
                {hasSteerablePlainDraft && steerCapability === 'cancel_and_requeue' && (
                  <button
                    type="button"
                    data-composer-interrupt-steer-btn=""
                    data-steer-action="cancel_and_requeue"
                    disabled={steerInFlight}
                    aria-label={t('composerQueue.interruptAndRequeue')}
                    title={
                      sendShortcutMode === 'enter'
                        ? t('composerQueue.directSteerTooltip', { shortcut: mac ? '⌘↩' : 'Ctrl+↩' })
                        : t('composerQueue.interruptAndRequeue')
                    }
                    onClick={() => void handleDirectSteerOrQueue('cancel_and_requeue')}
                    className="hx-focus hx-press inline-flex size-8 shrink-0 cursor-pointer items-center justify-center gap-1 rounded-full bg-hover-2 text-[12px] font-medium text-ink ring-1 ring-line-strong transition-colors hover:bg-hover disabled:cursor-default disabled:opacity-45 @[380px]:w-auto @[380px]:px-2.5"
                  >
                    <CornerDownLeft className="size-3.5 shrink-0" aria-hidden="true" />
                    <span className="hidden whitespace-nowrap @[380px]:inline">
                      {t('composerQueue.interruptAndRequeue')}
                    </span>
                  </button>
                )}
                {hasSteerablePlainDraft && steerCapability === 'unsupported' && (
                  <button
                    type="button"
                    data-composer-queue-btn=""
                    aria-label={t('composerQueue.queueAction')}
                    title={t('composerQueue.queueAction')}
                    onClick={() => void handleDirectSteerOrQueue('queue')}
                    className="hx-focus hx-press inline-flex size-8 shrink-0 cursor-pointer items-center justify-center gap-1 rounded-full bg-inset text-[12px] font-medium text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink @[380px]:w-auto @[380px]:px-2.5"
                  >
                    <ArrowUp className="size-3.5 shrink-0" aria-hidden="true" />
                    <span className="hidden whitespace-nowrap @[380px]:inline">
                      {t('composerQueue.queueAction')}
                    </span>
                  </button>
                )}
                <button
                  type="button"
                  data-stop-btn
                  aria-label={t('chat.stop')}
                  title={t('chat.stop')}
                  onClick={() => sessionId && void cancelActiveTurn(sessionId)}
                  className="hx-focus hx-press ml-1 inline-flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-full bg-ink text-page shadow-[var(--shadow-sm)] transition-opacity hover:opacity-90"
                >
                  <Square className="size-3 fill-current" />
                </button>
              </div>
            ) : (
              <button
                type="button"
                data-send-btn
                aria-label={t('chat.send')}
                title={t('chat.send')}
                disabled={!canSend}
                onClick={() => void submitSend()}
                className="hx-focus hx-press ml-1 inline-flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-full bg-ink text-page shadow-[var(--shadow-sm)] transition-opacity hover:opacity-90 disabled:cursor-default disabled:opacity-40"
              >
                <ArrowUp className="size-4" />
              </button>
            )}
          </div>
        </div>
      </div>
    </>
  )
}
