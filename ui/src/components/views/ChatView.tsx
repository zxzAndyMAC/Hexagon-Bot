// View 1: Instant Chat / Workspace (interaction.md §3.1; W1-UX-POLISH P0-1/3/4/5/6 & P1-2).
// Zero-popup cold start with workspace-aware starter chips, stick-to-bottom streaming with floating
// pill, 2-8 line auto-growing composer with auto-focus, keyboard-navigable @/# popovers without
// hardcoded paths, honest Target & Engine/Model selection, Codex/Claude reading canvas polish,
// and real `inspect_unknown_side_effect` scroll/highlight/expand recovery.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import type {
  BotId,
  MessageAttachment,
  MidTurnSwitchPolicy,
  ProtocolError,
  ReasoningFold,
  SwitchoverReason,
  SwitchoverTraceEvent,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastInfo, toastOk } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import {
  collectFromDataTransferSnapshot,
  collectFromFileList,
  collectFromFolderFileList,
  extractClipboardImages,
  processIncomingAttachments,
  snapshotDataTransfer,
  type IncomingAttachmentCandidate,
} from '@/lib/attachments'
import {
  collectTrustedWorkspaces,
  makeDemoWorkspaceFromPath,
  readableWorkspaceName,
} from '@/lib/workspaceScope'
import { isComposingEvent, isMac } from '@/keymap'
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
import { iconKeyForBackend } from '@/providerIcons'
import { useStickToBottom } from '@/hooks/useStickToBottom'
import { MarkdownBody } from '@/components/MarkdownBody'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { CodeChip } from '@/components/ui/code-chip'
import { Avatar } from '@/components/ui/avatar'
import { getCustomAvatar } from '@/lib/customAvatars'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { HexagonLogo } from '@/components/ui/HexagonLogo'
import { Input } from '@/components/ui/input'
import { PixelGrid, Shimmer } from '@/components/ui/spinner'
import { InlineError } from '@/components/ui/inline-error'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { MessageContextMenu } from '@/components/chat/ChatContextMenus'
import { ComposerAttachmentTray } from '@/components/chat/ComposerAttachmentTray'
import { ContextRingTrigger } from '@/components/chat/ContextWindowPopover'
import { UnifiedModelPickerPopover } from '@/components/chat/UnifiedModelPickerPopover'
import { GroupChatHeaderControls } from '@/components/chat/GroupChatOverlays'
import {
  GroupReplyTargetControl,
  PermissionShieldControl,
  QuickReplyBar,
  VoiceMicButton,
} from '@/components/chat/ChatComposerExtras'
import { WorktreeGitHubPanel } from './WorktreeGitHubPanel'

const COUNT_RECEIPT_RE = /^(\d+)\s+words?\s*·\s*(\d+)\s+characters?$/i

function formatReadChipSummary(
  receipt: ToolReceiptSummary,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string {
  // W2-QA-FIX-UI (A2c): localize singular/plural counts ONLY on structured `count` tool read chips;
  // never mutate user messages or assistant prose (D19).
  if (receipt.tool_name === 'count') {
    const match = COUNT_RECEIPT_RE.exec(receipt.summary.trim())
    if (match) {
      const words = Number(match[1])
      const chars = Number(match[2])
      const wordLabel =
        words === 1
          ? t('chat.countWordOne', { count: words })
          : t('chat.countWordOther', { count: words })
      const charLabel =
        chars === 1
          ? t('chat.countCharOne', { count: chars })
          : t('chat.countCharOther', { count: chars })
      return `${wordLabel} · ${charLabel}`
    }
  }
  return receipt.summary
}

function switchoverReasonKey(reason: SwitchoverReason, handoffUsed: boolean): string {
  switch (reason) {
    case 'quota_exhausted':
      return handoffUsed ? 'chat.switchoverQuotaExhausted' : 'chat.switchoverDirectQuotaExhausted'
    case 'rate_limited':
      return handoffUsed ? 'chat.switchoverRateLimited' : 'chat.switchoverDirectRateLimited'
    case 'auth_expired':
      return handoffUsed ? 'chat.switchoverAuthExpired' : 'chat.switchoverDirectAuthExpired'
    case 'backend_unavailable':
      return handoffUsed ? 'chat.switchoverBackendUnavailable' : 'chat.switchoverDirectBackendUnavailable'
    case 'context_overflow':
      return handoffUsed ? 'chat.switchoverContextOverflow' : 'chat.switchoverDirectContextOverflow'
    case 'manual_switch':
      return handoffUsed ? 'chat.switchoverManualSwitch' : 'chat.switchoverDirectManualSwitch'
    case 'primary_recovered':
      return handoffUsed ? 'chat.switchoverPrimaryRecovered' : 'chat.switchoverDirectPrimaryRecovered'
  }
}

const COMPOSER_MIN_HEIGHT = 44 // ~2 lines at 14px / 1.55
const COMPOSER_MAX_HEIGHT = 176 // ~8 lines before internal scroll

type ComposerPopover = 'target' | 'workspace' | 'backend' | 'attach' | null

function ReasoningBlock({
  summary,
  durationMs,
  tokPerSec,
  live,
}: {
  summary: string
  durationMs: number
  tokPerSec?: number | null
  live?: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(Boolean(live))
  const sec = (durationMs / 1000).toFixed(1)

  return (
    <div className="thinking-row" data-slot="reasoning-fold">
      <button
        type="button"
        className="thinking-toggle hx-focus rounded-[var(--r-xs)]"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        {live ? <PixelGrid /> : <Icon name="reasoning" size={13} className="text-ink-3" />}
        <span>{live ? <Shimmer>{t('chat.reasoningLive')}</Shimmer> : t('chat.reasoningTitle')}</span>
        <span className="font-mono text-[11.5px] text-ink-3 tabular-nums">{sec}s</span>
        {tokPerSec != null && (
          <span className="font-mono text-[11.5px] text-ink-3 tabular-nums">
            · {tokPerSec.toFixed(1)} tok/s
          </span>
        )}
        <Icon name={open ? 'chevron-up' : 'chevron-down'} size={12} className="text-ink-3" />
      </button>
      {open && (
        <div className="thinking-full text-[12px]" data-reasoning-body>
          {summary}
        </div>
      )}
    </div>
  )
}

function ToolReceiptList({
  receipts,
  turnId,
  forcedExpandedCalls,
  highlightedCallId,
  onOpenFile,
}: {
  receipts: ToolReceiptSummary[]
  turnId: string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  onOpenFile?: (path: string) => void
}) {
  const { t } = useTranslation()
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  if (receipts.length === 0) return null

  const readChips = receipts.filter((r) => r.tier === 'read_chip')
  const writeCards = receipts.filter((r) => r.tier === 'write_or_command_card')

  return (
    <div className="my-2 flex flex-col gap-1.5" data-slot="tool-receipts">
      {readChips.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5" data-tier="read_chip">
          {readChips.map((r) =>
            r.affected_target && onOpenFile ? (
              <button
                key={r.call_id}
                type="button"
                onClick={() => onOpenFile(r.affected_target!)}
                className="hx-focus cursor-pointer rounded-[var(--r-xs)]"
              >
                <CodeChip file>{`${r.tool_name} · ${formatReadChipSummary(r, t)}`}</CodeChip>
              </button>
            ) : (
              <CodeChip key={r.call_id} file={Boolean(r.affected_target)}>
                {`${r.tool_name} · ${formatReadChipSummary(r, t)}`}
              </CodeChip>
            ),
          )}
        </div>
      )}

      {writeCards.map((r) => {
        const isForced = Boolean(forcedExpandedCalls[r.call_id])
        const isOpen = isForced || (expanded[r.call_id] ?? false)
        const isHighlighted = highlightedCallId === r.call_id
        const statusVariant =
          r.status === 'committed'
            ? 'ok'
            : r.status === 'failed'
              ? 'err'
              : r.status === 'outcome_unknown'
                ? 'warn'
                : 'neutral'
        const statusText =
          r.status === 'committed'
            ? t('chat.toolStatusCommitted')
            : r.status === 'failed'
              ? t('chat.toolStatusFailed')
              : r.status === 'outcome_unknown'
                ? t('chat.toolStatusUnknown')
                : t('chat.toolStatusRunning')

        return (
          <div
            key={r.call_id}
            data-tier="write_or_command_card"
            data-tool-status={r.status}
            data-tool-call-id={r.call_id}
            data-tool-turn-id={turnId}
            data-tool-expanded={isOpen ? 'true' : 'false'}
            data-tool-highlighted={isHighlighted ? 'true' : undefined}
            className={[
              'rounded-[var(--r-card)] bg-surface shadow-[var(--shadow-card)] transition-shadow duration-150',
              isHighlighted ? 'ring-2 ring-orange shadow-[var(--focus-ring)]' : '',
            ].join(' ')}
          >
            <button
              type="button"
              aria-expanded={isOpen}
              onClick={() => setExpanded((prev) => ({ ...prev, [r.call_id]: !isOpen }))}
              className="hx-focus flex w-full cursor-pointer items-center gap-2 rounded-[var(--r-card)] px-3 py-2 text-left text-[12.5px]"
            >
              <Icon name="terminal" size={13} className="text-ink-2" />
              <span className="font-mono text-[12px] font-medium text-ink">{r.tool_name}</span>
              <span className="min-w-0 flex-1 truncate text-ink-2">{r.summary}</span>
              <Badge variant={statusVariant} loading={r.status === 'running'}>
                {statusText}
              </Badge>
              <Icon name={isOpen ? 'chevron-up' : 'chevron-down'} size={13} className="text-ink-3" />
            </button>
            {isOpen && (
              <div
                data-tool-details={r.call_id}
                className="border-t border-line-soft bg-inset px-3 py-2 text-[12px] text-ink-2"
              >
                {r.affected_target && (
                  <div className="mb-1 flex items-center gap-1.5 font-mono text-[11.5px]">
                    <FileTypeIcon name={r.affected_target} kind="file" size={13} />
                    {onOpenFile ? (
                      <button
                        type="button"
                        onClick={() => onOpenFile(r.affected_target!)}
                        className="hx-focus cursor-pointer text-left underline decoration-line hover:text-ink"
                      >
                        {r.affected_target}
                      </button>
                    ) : (
                      <span>{r.affected_target}</span>
                    )}
                  </div>
                )}
                <div className="font-mono text-[11.5px]">{r.summary}</div>
                {r.status === 'outcome_unknown' && (
                  <div
                    role="alert"
                    className="mt-2 flex items-start gap-2 rounded-[var(--r-sm)] bg-orange-tint px-2.5 py-2 text-[12px] text-orange-ink"
                  >
                    <Icon name="warn" size={14} className="mt-0.5 shrink-0 text-orange" />
                    <span>{t('chat.toolOutcomeUnknownHint')}</span>
                  </div>
                )}
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}

function SwitchoverBanner({
  trace,
  botLabel,
  targetBackendLabel,
}: {
  trace: SwitchoverTraceEvent
  botLabel: string
  targetBackendLabel: string
}) {
  const { t } = useTranslation()
  const message = t(switchoverReasonKey(trace.reason, trace.handoff_used), {
    bot: botLabel,
    backend: targetBackendLabel,
  })
  return (
    <div
      data-slot="switchover-trace"
      data-switchover-reason={trace.reason}
      className="my-2 flex flex-wrap items-center gap-2 rounded-[var(--r-card)] bg-accent-tint px-3 py-2 text-[12px] text-ink"
    >
      <Icon name="bolt" size={14} className="shrink-0 text-accent-ink" />
      <span className="font-medium text-accent-ink">{t('chat.switchoverLabel')}</span>
      <span className="text-ink-2" data-switchover-message>
        {message}
      </span>
    </div>
  )
}

export function AttachmentCard({
  attachment,
  onRemove,
  onOpenFile,
}: {
  attachment: MessageAttachment
  onRemove?: () => void
  onOpenFile?: (path: string) => void
}) {
  const { t } = useTranslation()
  if (attachment.kind === 'file_ref') {
    return (
      <span className="inline-flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]">
        <FileTypeIcon name={attachment.display_path} kind="file" size={13} />
        {onOpenFile ? (
          <button
            type="button"
            onClick={() => onOpenFile(attachment.display_path)}
            className="hx-focus cursor-pointer font-mono text-[11.5px] hover:underline"
          >
            {attachment.display_path}
          </button>
        ) : (
          <span className="font-mono text-[11.5px]">{attachment.display_path}</span>
        )}
        {onRemove && (
          <button
            type="button"
            aria-label={t('chat.removeAttachment')}
            onClick={onRemove}
            className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </span>
    )
  }
  if (attachment.kind === 'staged_asset') {
    const detailParts: string[] = []
    if (attachment.asset_kind === 'folder' && attachment.folder_file_count != null) {
      detailParts.push(
        `${attachment.folder_file_count}${attachment.folder_truncated ? '+' : ''} ${t('attachments.filesUnit')}`,
      )
    } else if (attachment.asset_kind === 'image' && attachment.width != null && attachment.height != null) {
      detailParts.push(`${attachment.width}×${attachment.height}`)
    }
    detailParts.push(formatBytes(attachment.byte_len))
    if (attachment.asset_kind === 'folder' && attachment.folder_truncated) {
      detailParts.push(t('attachments.truncatedLabel'))
    }
    return (
      <span
        data-slot="staged-asset-card"
        data-asset-kind={attachment.asset_kind}
        data-attachment-id={attachment.attachment_id}
        className="inline-flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2 py-1 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]"
      >
        {attachment.asset_kind === 'folder' ? (
          <Icon name="folder" size={13} className="shrink-0 text-ink-3" />
        ) : attachment.asset_kind === 'image' ? (
          <Icon name="image" size={13} className="shrink-0 text-ink-3" />
        ) : (
          <FileTypeIcon name={attachment.display_name} kind="file" size={13} />
        )}
        <span className="max-w-[220px] truncate font-mono text-[11.5px]">
          {attachment.asset_kind === 'folder' ? `${attachment.display_name}/` : attachment.display_name}
        </span>
        <span className="shrink-0 font-mono text-[10.5px] text-ink-3 tabular-nums">
          {detailParts.join(' · ')}
        </span>
        {onRemove && (
          <button
            type="button"
            aria-label={t('chat.removeAttachment')}
            onClick={onRemove}
            className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </span>
    )
  }
  const ann = attachment.annotation
  return (
    <div
      data-slot="untrusted-element-card"
      data-trust={ann.trust}
      className="flex flex-col gap-1 rounded-[var(--r-card)] bg-orange-tint px-3 py-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)]"
    >
      <div className="flex items-center gap-2">
        <Badge variant="warn">{t('chat.untrustedBadge')}</Badge>
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-ink-2">{ann.css_selector}</span>
        {onRemove && (
          <button
            type="button"
            aria-label={t('chat.removeAttachment')}
            onClick={onRemove}
            className="hx-focus cursor-pointer rounded-[var(--r-xs)] text-ink-3 hover:text-ink"
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </div>
      <div className="text-[11.5px] text-ink-2">{ann.user_note}</div>
      <div className="flex items-center justify-between gap-2 text-[11px] text-ink-2">
        <span className="truncate font-mono">{ann.url}</span>
        <span>{t('chat.untrustedNotice')}</span>
      </div>
    </div>
  )
}

function MessageActionBar({
  text,
  onRetry,
  onReply,
  retryDisabled,
}: {
  text: string
  onRetry?: () => void
  onReply?: () => void
  retryDisabled?: boolean
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (timerRef.current) clearTimeout(timerRef.current)
    },
    [],
  )

  const handleCopy = () => {
    void navigator.clipboard?.writeText(text).catch(() => {})
    setCopied(true)
    toastOk(t('common.copied'))
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => setCopied(false), 1800)
  }

  return (
    <div
      data-slot="message-actions"
      className="flex items-center gap-0.5 rounded-[var(--r-sm)] bg-surface p-0.5 opacity-0 shadow-[var(--shadow-xs)] ring-1 ring-line transition-opacity duration-150 group-hover/msg:opacity-100 group-focus-within/msg:opacity-100"
    >
      {onReply && (
        <IconButton
          label={t('chat.quickReply')}
          size="sm"
          data-msg-reply
          onClick={onReply}
        >
          <Icon name="undo" size={12} />
        </IconButton>
      )}
      <IconButton
        label={copied ? t('common.copied') : t('chat.copyMessage')}
        size="sm"
        data-msg-copy
        onClick={handleCopy}
      >
        <Icon name={copied ? 'check' : 'copy'} size={12} />
      </IconButton>
      {onRetry && (
        <IconButton
          label={t('chat.retryMessage')}
          size="sm"
          disabled={retryDisabled}
          data-msg-retry
          onClick={onRetry}
        >
          <Icon name="refresh" size={12} />
        </IconButton>
      )}
    </div>
  )
}

export function ChatView({ macOverride }: { macOverride?: boolean } = {}) {
  const { t } = useTranslation()
  const mac = macOverride ?? isMac
  const prefersReducedMotion = useReducedMotion()
  const skipMotion = Boolean(prefersReducedMotion) || import.meta.env?.MODE === 'test'
  const clientMode = useAppStore((s) => s.client.mode)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const boundWorkspacesLoaded = useAppStore((s) => s.boundWorkspacesLoaded)
  const pickingWorkspace = useAppStore((s) => s.pickingWorkspace)
  const unbindingWorkspaceId = useAppStore((s) => s.unbindingWorkspaceId)
  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const composerFocusSeq = useAppStore((s) => s.composerFocusSeq)
  const snapshots = useAppStore((s) => s.snapshots)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const sessionErrors = useAppStore((s) => s.sessionErrors)
  const draftsBySession = useAppStore((s) => s.draftsBySession)
  const pastedSnippetsBySession = useAppStore((s) => s.pastedSnippetsBySession)
  const attachmentsBySession = useAppStore((s) => s.attachmentsBySession)
  const overrideBackendBySession = useAppStore((s) => s.overrideBackendBySession)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const backends = useAppStore((s) => s.backends)

  const setSessionDraft = useAppStore((s) => s.setSessionDraft)
  const addPastedSnippet = useAppStore((s) => s.addPastedSnippet)
  const removePastedSnippet = useAppStore((s) => s.removePastedSnippet)
  const addAttachment = useAppStore((s) => s.addAttachment)
  const removeAttachment = useAppStore((s) => s.removeAttachment)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const unbindWorkspace = useAppStore((s) => s.unbindWorkspace)
  const bindWorkspace = useAppStore((s) => s.bindWorkspace)
  const detachWorkspace = useAppStore((s) => s.detachWorkspace)
  const sendMessage = useAppStore((s) => s.sendMessage)
  const cancelActiveTurn = useAppStore((s) => s.cancelActiveTurn)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const switchEmptySessionTarget = useAppStore((s) => s.switchEmptySessionTarget)
  const switchTurnBackend = useAppStore((s) => s.switchTurnBackend)
  const setSessionBackendOverride = useAppStore((s) => s.setSessionBackendOverride)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const setSidecarTab = useAppStore((s) => s.setSidecarTab)
  const setBrowserAnnotateMode = useAppStore((s) => s.setBrowserAnnotateMode)
  const workspacePopoverRequestSeq = useAppStore((s) => s.workspacePopoverRequestSeq)
  const customAvatars = useAppStore((s) => s.customAvatars)
  const replyToBySession = useAppStore((s) => s.replyToBySession)
  const setReplyTo = useAppStore((s) => s.setReplyTo)
  const richAttachmentsBySession = useAppStore((s) => s.richAttachmentsBySession)
  const addRichAttachments = useAppStore((s) => s.addRichAttachments)
  const removeRichAttachment = useAppStore((s) => s.removeRichAttachment)
  const recentMentionIds = useAppStore((s) => s.recentMentionIds)
  const recordMentionUse = useAppStore((s) => s.recordMentionUse)
  const permissionModeBySession = useAppStore((s) => s.permissionModeBySession)
  const setPermissionMode = useAppStore((s) => s.setPermissionMode)
  const groupReplyTargetBySession = useAppStore((s) => s.groupReplyTargetBySession)
  const setGroupReplyTarget = useAppStore((s) => s.setGroupReplyTarget)
  const compactSessionContext = useAppStore((s) => s.compactSessionContext)
  const voiceConfig = useAppStore((s) => s.voiceConfig)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const openVirtualPreviewFile = useAppStore((s) => s.openVirtualPreviewFile)

  const [dragOver, setDragOver] = useState(false)
  const dragCounterRef = useRef(0)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const folderInputRef = useRef<HTMLInputElement>(null)
  const [openComposerPopover, setOpenComposerPopoverState] = useState<ComposerPopover>(null)
  const openComposerPopoverRef = useRef<ComposerPopover>(null)
  const suppressCloseAutoFocusRef = useRef(false)
  const [workspaceInput, setWorkspaceInput] = useState('')
  const [mentionQuery, setMentionQuery] = useState<string | null>(null)
  const [pathQuery, setPathQuery] = useState<string | null>(null)
  const [popoverActiveIndex, setPopoverActiveIndex] = useState(0)
  const [selectedMentions, setSelectedMentions] = useState<BotId[]>([])
  const [forcedExpandedCalls, setForcedExpandedCalls] = useState<Record<string, boolean>>({})
  const [highlightedCallId, setHighlightedCallId] = useState<string | null>(null)
  const [sendSeq, setSendSeq] = useState(0)
  const [composerModeState, setComposerModeState] = useState<{
    sessionId: string | null
    mode: 'write' | 'preview'
  }>({ sessionId: null, mode: 'write' })
  const [expandedPastePreviewState, setExpandedPastePreviewState] = useState<{
    sessionId: string | null
    ids: Record<string, boolean>
  }>({ sessionId: null, ids: {} })
  const [selectionSeq, setSelectionSeq] = useState(0)
  const highlightTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const savedSelectionRef = useRef<{ start: number; end: number } | null>(null)
  const pendingSelectionRef = useRef<{ start: number; end: number } | null>(null)
  const restoreFocusRef = useRef(false)

  const setComposerPopover = useCallback((next: ComposerPopover) => {
    openComposerPopoverRef.current = next
    setOpenComposerPopoverState(next)
  }, [])

  // Prevent unmounting Radix FocusScope's delayed setTimeout(0) focus restoration from
  // stealing focus from an immediately-opened sibling Popover or the composer textarea.
  const handleComposerPopoverCloseAutoFocus = useCallback((e: Event) => {
    if (openComposerPopoverRef.current !== null || suppressCloseAutoFocusRef.current) {
      suppressCloseAutoFocusRef.current = false
      e.preventDefault()
    }
  }, [])

  const snapshot = activeSessionId ? snapshots[activeSessionId] : undefined
  const liveTurn = activeSessionId ? liveTurns[activeSessionId] : undefined
  const inlineError = activeSessionId ? sessionErrors[activeSessionId] : null
  const draft = activeSessionId ? draftsBySession[activeSessionId] ?? '' : ''
  const pastedSnippets = useMemo(
    () => (activeSessionId ? pastedSnippetsBySession[activeSessionId] ?? [] : []),
    [activeSessionId, pastedSnippetsBySession],
  )
  const attachments = activeSessionId ? attachmentsBySession[activeSessionId] ?? [] : []
  const richAttachments = useMemo(
    () => (activeSessionId ? richAttachmentsBySession[activeSessionId] ?? [] : []),
    [activeSessionId, richAttachmentsBySession],
  )
  const activeReplyTo = activeSessionId ? replyToBySession[activeSessionId] ?? null : null
  const permissionMode = activeSessionId
    ? permissionModeBySession[activeSessionId] ?? 'controlled_approval'
    : 'controlled_approval'
  const groupReplyTarget = activeSessionId
    ? groupReplyTargetBySession[activeSessionId] ?? { mode: 'smart' as const }
    : { mode: 'smart' as const }
  const backendOverride = activeSessionId ? overrideBackendBySession[activeSessionId] : null

  const entries: TimelineEntry[] = useMemo(() => snapshot?.entries ?? [], [snapshot?.entries])
  const workspace = snapshot?.summary.workspace ?? { kind: 'unbound' }
  const target = snapshot?.summary.target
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
  const isTauriMode = clientMode === 'tauri'
  const isColdStart = entries.length === 0 && !liveTurn

  // P0-1 & P1-4: Stick-to-bottom tracking across committed entries, sends, and live streaming deltas.
  const { scrollRef, showScrollButton, hasNewContent, onScroll, scrollToBottom, pinToBottom, cancelPin } =
    useStickToBottom([
      activeSessionId,
      sendSeq,
      entries.length,
      liveTurn?.text.length ?? 0,
      liveTurn?.reasoning.length ?? 0,
      liveTurn?.tool_receipts.length ?? 0,
    ])

  const composerMode: 'write' | 'preview' =
    composerModeState.sessionId === activeSessionId ? composerModeState.mode : 'write'
  const setComposerMode = useCallback(
    (mode: 'write' | 'preview') => {
      setComposerModeState({ sessionId: activeSessionId, mode })
    },
    [activeSessionId],
  )
  const expandedPastePreviewIds =
    expandedPastePreviewState.sessionId === activeSessionId ? expandedPastePreviewState.ids : {}
  const setExpandedPastePreviewIds = useCallback(
    (updater: Record<string, boolean> | ((prev: Record<string, boolean>) => Record<string, boolean>)) => {
      setExpandedPastePreviewState((cur) => {
        const base = cur.sessionId === activeSessionId ? cur.ids : {}
        const nextIds = typeof updater === 'function' ? updater(base) : updater
        return { sessionId: activeSessionId, ids: nextIds }
      })
    },
    [activeSessionId],
  )

  // Reset transient selection refs when switching sessions (mode & preview state auto-reset via session key).
  useEffect(() => {
    savedSelectionRef.current = null
    pendingSelectionRef.current = null
    restoreFocusRef.current = false
  }, [activeSessionId])

  // P0-1: Auto-focus composer textarea on cold start and after Cmd+N / session creation (when no modal is open).
  useEffect(() => {
    if (typeof document === 'undefined') return
    if (document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]')) {
      return
    }
    textareaRef.current?.focus()
  }, [activeSessionId, composerFocusSeq])

  // Restore exact textarea focus and cursor selection after Write/Preview toggles,
  // Markdown keyboard shortcuts, or expanding a collapsed paste capsule.
  useLayoutEffect(() => {
    if (composerMode !== 'write') return
    const el = textareaRef.current
    if (!el) return
    if (restoreFocusRef.current) {
      restoreFocusRef.current = false
      el.focus()
    }
    if (pendingSelectionRef.current) {
      const { start, end } = pendingSelectionRef.current
      pendingSelectionRef.current = null
      const clampedStart = Math.max(0, Math.min(start, el.value.length))
      const clampedEnd = Math.max(clampedStart, Math.min(end, el.value.length))
      el.setSelectionRange(clampedStart, clampedEnd)
    }
  }, [composerMode, draft, selectionSeq])

  // P0-1: Auto-grow composer textarea cleanly between 2 lines and 8 lines.
  useLayoutEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = 'auto'
    const measured = el.scrollHeight
    const clamped = Math.max(COMPOSER_MIN_HEIGHT, Math.min(COMPOSER_MAX_HEIGHT, measured || COMPOSER_MIN_HEIGHT))
    el.style.height = `${clamped}px`
    el.style.overflowY = measured > COMPOSER_MAX_HEIGHT ? 'auto' : 'hidden'
  }, [draft, activeSessionId, composerMode])

  // Open Workspace / Worktree popover when triggered from Cmd+K palette.
  useEffect(() => {
    if (workspacePopoverRequestSeq > 0) {
      setComposerPopover('workspace')
    }
  }, [workspacePopoverRequestSeq, setComposerPopover])

  useEffect(
    () => () => {
      if (highlightTimerRef.current) clearTimeout(highlightTimerRef.current)
    },
    [],
  )

  const trustedWorkspaces = useMemo(
    () =>
      boundWorkspacesLoaded
        ? boundWorkspaces
        : collectTrustedWorkspaces(sessions, snapshots, boundWorkspaces),
    [boundWorkspacesLoaded, boundWorkspaces, sessions, snapshots],
  )

  const targetName = useMemo(() => {
    if (!target) return bots[0]?.display_name ?? 'Bot'
    if (target.kind === 'direct_bot') {
      return bots.find((b) => b.bot_id === target.bot_id)?.display_name ?? target.bot_id
    }
    return groups.find((g) => g.group_id === target.group_id)?.display_name ?? target.group_id
  }, [target, bots, groups])

  const activeBackend = useMemo(() => {
    const id =
      liveTurn?.backend_id ??
      backendOverride?.backend_id ??
      backends.find((b) => b.ui_status.primary === 'ready')?.backend_id ??
      backends[0]?.backend_id
    return backends.find((b) => b.backend_id === id) ?? null
  }, [liveTurn, backendOverride, backends])

  const activeModel =
    liveTurn?.model_id ?? backendOverride?.model_id ?? activeBackend?.available_models[0] ?? 'default'

  const botName = (id: BotId) => bots.find((b) => b.bot_id === id)?.display_name ?? id
  const backendDisplayName = (backendId: string) =>
    backends.find((b) => b.backend_id === backendId)?.display_name ?? backendId

  // Track turns where an engine fallback or switchover occurred so P1-2 keeps a visible badge.
  const switchoverTurnIds = useMemo(() => {
    const ids = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'switchover_notice') {
        ids.add(entry.kind.trace.turn_id)
      }
    }
    return ids
  }, [entries])

  // P0-3: Real workspace paths discovered strictly from the current session's timeline receipts & attachments (ZERO hardcoded DEMO_PATHS).
  const observedWorkspacePaths = useMemo(() => {
    if (workspace.kind === 'unbound') return []
    const seen = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'assistant_message') {
        for (const r of entry.kind.tool_receipts) {
          if (r.affected_target) seen.add(r.affected_target)
        }
      } else if (entry.kind.kind === 'user_message') {
        for (const att of entry.kind.attachments) {
          if (att.kind === 'file_ref' && att.display_path) seen.add(att.display_path)
        }
      }
    }
    return [...seen]
  }, [workspace.kind, entries])

  const filteredMentions = useMemo(() => {
    const matched = bots.filter((b) =>
      mentionQuery == null ? true : b.display_name.toLowerCase().includes(mentionQuery),
    )
    const recencyMap = new Map(recentMentionIds.map((id, idx) => [id, idx]))
    return [...matched].sort((a, b) => {
      const ra = recencyMap.get(a.bot_id)
      const rb = recencyMap.get(b.bot_id)
      if (ra !== undefined && rb !== undefined) return ra - rb
      if (ra !== undefined) return -1
      if (rb !== undefined) return 1
      return 0
    })
  }, [bots, mentionQuery, recentMentionIds])

  const recentMentionSplitIndex = useMemo(() => {
    if (recentMentionIds.length === 0) return -1
    const recSet = new Set(recentMentionIds)
    let lastRecent = -1
    filteredMentions.forEach((b, idx) => {
      if (recSet.has(b.bot_id)) lastRecent = idx
    })
    return lastRecent >= 0 && lastRecent < filteredMentions.length - 1 ? lastRecent : -1
  }, [filteredMentions, recentMentionIds])

  const pathOptions = useMemo(() => {
    if (pathQuery === null) return []
    if (workspace.kind === 'unbound') {
      return [{ kind: 'bind_workspace' as const, id: '__bind_workspace__' }]
    }
    const q = pathQuery.trim().toLowerCase()
    const matching = observedWorkspacePaths
      .filter((p) => (q ? p.toLowerCase().includes(q) : true))
      .map((path) => ({ kind: 'path' as const, id: path, path }))
    if (q && !matching.some((m) => m.path.toLowerCase() === q)) {
      matching.push({ kind: 'path' as const, id: pathQuery.trim(), path: pathQuery.trim() })
    }
    return matching
  }, [pathQuery, workspace.kind, observedWorkspacePaths])

  // Keep keyboard highlight index valid whenever query or options change.
  useEffect(() => {
    setPopoverActiveIndex(0)
  }, [mentionQuery, pathQuery])

  const handleDraftChange = (val: string) => {
    if (!activeSessionId) return
    setSessionDraft(activeSessionId, val)
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(val)
    const hashMatch = /(?:^|\s)#([^\s]*)$/.exec(val)
    setMentionQuery(atMatch ? atMatch[1].toLowerCase() : null)
    setPathQuery(hashMatch ? hashMatch[1] : null)
  }

  const insertMention = (botId: BotId, name: string) => {
    if (!activeSessionId) return
    const replaced = draft.replace(/@[^\s]*$/, `@${name} `)
    setSessionDraft(activeSessionId, replaced === draft ? `${draft}@${name} ` : replaced)
    setSelectedMentions((prev) => (prev.includes(botId) ? prev : [...prev, botId]))
    recordMentionUse(botId)
    setMentionQuery(null)
    textareaRef.current?.focus()
  }

  const insertPathRef = (path: string) => {
    if (!activeSessionId) return
    const replaced = draft.replace(/#[^\s]*$/, `#${path} `)
    setSessionDraft(activeSessionId, replaced === draft ? `${draft}#${path} ` : replaced)
    addAttachment(activeSessionId, { kind: 'file_ref', display_path: path, mime_type: null, byte_len: 0 })
    setPathQuery(null)
    textareaRef.current?.focus()
  }

  const triggerBindFromPathPopover = async () => {
    setPathQuery(null)
    await pickAndBindWorkspace(activeSessionId)
    textareaRef.current?.focus()
  }

  const canSend =
    Boolean(activeSessionId) &&
    (draft.trim().length > 0 ||
      pastedSnippets.length > 0 ||
      attachments.length > 0 ||
      richAttachments.length > 0)

  const handleOpenFileInIde = useCallback(
    (relPath: string) => {
      if (!activeSessionId || workspace.kind === 'unbound') return
      void openWorkspaceFile(activeSessionId, workspace.scope_id, relPath)
    },
    [activeSessionId, workspace, openWorkspaceFile],
  )

  const ingestCandidates = useCallback(
    async (candidates: IncomingAttachmentCandidate[]) => {
      if (!activeSessionId || candidates.length === 0) return
      const res = await processIncomingAttachments(
        candidates,
        richAttachments,
        t('attachments.filesUnit'),
        t('attachments.truncatedLabel'),
      )
      if (res.accepted.length > 0) {
        addRichAttachments(activeSessionId, res.accepted)
      }
      if (res.skipped.length > 0) {
        toastInfo(t('attachments.skippedNotice', { count: res.skipped.length }))
      }
    },
    [activeSessionId, richAttachments, addRichAttachments, t],
  )

  const handleFileInputChange = async (e: React.ChangeEvent<HTMLInputElement>, isFolder = false) => {
    const fileList = e.target.files ? Array.from(e.target.files) : []
    e.target.value = ''
    if (fileList.length === 0) return
    const candidates = isFolder ? collectFromFolderFileList(fileList) : collectFromFileList(fileList)
    await ingestCandidates(candidates)
  }

  const previewText = useMemo(
    () => composeOutgoingMessage(draft, pastedSnippets),
    [draft, pastedSnippets],
  )

  const applyComposerEdit = (edit: TextEditResult, focusTextarea = false) => {
    if (!activeSessionId) return
    if (focusTextarea) {
      restoreFocusRef.current = true
    }
    pendingSelectionRef.current = { start: edit.selectionStart, end: edit.selectionEnd }
    savedSelectionRef.current = { start: edit.selectionStart, end: edit.selectionEnd }
    handleDraftChange(edit.value)
    setSelectionSeq((n) => n + 1)
  }

  const handleToggleComposerMode = () => {
    if (composerMode === 'write') {
      const el = textareaRef.current
      if (el) {
        savedSelectionRef.current = {
          start: el.selectionStart ?? draft.length,
          end: el.selectionEnd ?? draft.length,
        }
      }
      setMentionQuery(null)
      setPathQuery(null)
      setComposerMode('preview')
    } else {
      restoreFocusRef.current = true
      pendingSelectionRef.current = savedSelectionRef.current
      setComposerMode('write')
      setSelectionSeq((n) => n + 1)
    }
  }

  const handleExpandPastedSnippet = (snippet: PastedSnippet) => {
    if (!activeSessionId) return
    const el = textareaRef.current
    const cursor = el
      ? { start: el.selectionStart ?? draft.length, end: el.selectionEnd ?? draft.length }
      : savedSelectionRef.current
    const edit = expandSnippetIntoDraft(draft, snippet.text, cursor?.start, cursor?.end)
    removePastedSnippet(activeSessionId, snippet.id)
    setExpandedPastePreviewIds((prev) => {
      if (!(snippet.id in prev)) return prev
      const next = { ...prev }
      delete next[snippet.id]
      return next
    })
    setComposerMode('write')
    applyComposerEdit(edit, true)
  }

  const handleSend = async (explicitText?: string) => {
    if (!activeSessionId) return
    if (explicitText === undefined && !canSend) return
    const mentions = [...selectedMentions]
    setSelectedMentions([])
    setMentionQuery(null)
    setPathQuery(null)
    setComposerMode('write')
    setExpandedPastePreviewIds({})
    // P1-4: Force-pin timeline to bottom across long-message height/reflow jumps so the
    // "Scroll to bottom" pill never spuriously appears right after sending a message.
    pinToBottom()
    setSendSeq((n) => n + 1)
    await sendMessage(activeSessionId, explicitText, mentions)
    pinToBottom()
  }

  const handleDropFolder = async (e: React.DragEvent) => {
    e.preventDefault()
    dragCounterRef.current = 0
    setDragOver(false)
    if (!activeSessionId) return

    // D38: First inspect dropped files / folders via synchronous DataTransfer snapshot.
    const snap = snapshotDataTransfer(e.dataTransfer)
    if (snap.entries.length > 0 || snap.fallbackFiles.length > 0) {
      const candidates = await collectFromDataTransferSnapshot(snap)
      if (candidates.length > 0) {
        await ingestCandidates(candidates)
        return
      }
    }

    // Trust boundary (D04 / W1-02): in real Tauri desktop mode, OS folder drops are handled
    // exclusively by the desktop host (`hex://workspace-bound`). Renderer DOM drop MUST NEVER
    // derive local path hashes or dispatch bind_workspace / bind_workspace_path.
    if (isTauriMode) {
      return
    }
    const droppedText =
      e.dataTransfer.getData('text/uri-list') ||
      e.dataTransfer.getData('text/plain') ||
      e.dataTransfer.files?.[0]?.name ||
      ''
    const normalized = droppedText.replace(/^file:\/\//, '').trim()
    if (!normalized) return
    await bindWorkspace(activeSessionId, makeDemoWorkspaceFromPath(normalized))
  }

  // P0-5: Scroll to, highlight, and expand the matching `outcome_unknown` tool card in the timeline.
  const inspectUnknownSideEffect = (turnId: string) => {
    setActiveView('chat')
    let matchedCallId: string | null = null
    for (const entry of entries) {
      if (entry.kind.kind === 'assistant_message' && entry.kind.turn_id === turnId) {
        const hit = entry.kind.tool_receipts.find((r) => r.status === 'outcome_unknown')
        if (hit) {
          matchedCallId = hit.call_id
          break
        }
      }
    }
    if (!matchedCallId && liveTurn && liveTurn.turn_id === turnId) {
      matchedCallId = liveTurn.tool_receipts.find((r) => r.status === 'outcome_unknown')?.call_id ?? null
    }
    if (!matchedCallId) {
      for (let i = entries.length - 1; i >= 0; i -= 1) {
        const k = entries[i].kind
        if (k.kind === 'assistant_message') {
          const hit = k.tool_receipts.find((r) => r.status === 'outcome_unknown')
          if (hit) {
            matchedCallId = hit.call_id
            break
          }
        }
      }
    }

    if (matchedCallId) {
      const targetCallId = matchedCallId
      setForcedExpandedCalls((prev) => ({ ...prev, [targetCallId]: true }))
      setHighlightedCallId(targetCallId)
      if (highlightTimerRef.current) clearTimeout(highlightTimerRef.current)
      highlightTimerRef.current = setTimeout(() => {
        setHighlightedCallId((cur) => (cur === targetCallId ? null : cur))
      }, 2400)
      const cardEl = document.querySelector<HTMLElement>(`[data-tool-call-id="${targetCallId}"]`)
      cardEl?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
    } else {
      const fallbackEl = document.querySelector<HTMLElement>('[data-tool-status="outcome_unknown"]')
      fallbackEl?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
    }
  }

  const renderRecoveryActions = (error: ProtocolError) => {
    const action = error.recovery_action
    switch (action.kind) {
      case 'open_engine_center':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="gauge" size={12} />
            {t('chat.errorOpenEngineCenter')}
          </Button>
        )
      case 'switch_backend':
        return (
          <Button size="xs" variant="primary" onClick={() => setComposerPopover('backend')}>
            <Icon name="bolt" size={12} />
            {t('chat.errorSwitchBackend')}
          </Button>
        )
      case 'reauthenticate':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="key" size={12} />
            {t('chat.errorReauth')}
          </Button>
        )
      case 'request_os_permission':
        return (
          <Button size="xs" variant="primary" onClick={() => setActiveView('usage')}>
            <Icon name="shield" size={12} />
            {t('chat.errorRequestPermission')}
          </Button>
        )
      case 'inspect_unknown_side_effect':
        return (
          <Button
            size="xs"
            variant="primary"
            data-inspect-unknown-btn
            onClick={() => inspectUnknownSideEffect(action.turn_id)}
          >
            <Icon name="warn" size={12} />
            {t('chat.errorInspectUnknown')}
          </Button>
        )
      default:
        return null
    }
  }

  const handleTargetPick = (nextTarget: { kind: 'direct_bot'; bot_id: BotId } | { kind: 'group_chat'; group_id: string }, title: string) => {
    setComposerPopover(null)
    if (isColdStart && activeSessionId) {
      void switchEmptySessionTarget(activeSessionId, nextTarget, title)
    } else {
      void createNewSession(nextTarget, workspace, title)
    }
  }

  const handleBackendSelect = async (backendId: string, modelId: string, policy: MidTurnSwitchPolicy) => {
    if (!activeSessionId) return
    setComposerPopover(null)
    if (liveTurn) {
      await switchTurnBackend(activeSessionId, liveTurn.bot_id, backendId, modelId, policy)
    } else {
      setSessionBackendOverride(activeSessionId, { backend_id: backendId, model_id: modelId })
    }
  }

  // P0-6: Dynamic starter chips adapting cleanly to unbound vs bound workspace.
  const starters =
    workspace.kind === 'unbound'
      ? [t('chat.starterUnbound1'), t('chat.starterUnbound2'), t('chat.starterUnbound3')]
      : [t('chat.starter1'), t('chat.starter2'), t('chat.starter3')]

  const activeMentionIdx =
    filteredMentions.length > 0 ? Math.min(popoverActiveIndex, filteredMentions.length - 1) : -1
  const activePathIdx =
    pathOptions.length > 0 ? Math.min(popoverActiveIndex, pathOptions.length - 1) : -1

  const activeDescendantId =
    mentionQuery !== null && activeMentionIdx >= 0
      ? `mention-opt-${activeMentionIdx}`
      : pathQuery !== null && activePathIdx >= 0
        ? `path-opt-${activePathIdx}`
        : undefined

  return (
    <div
      data-slot="chat-view"
      onDragEnter={(e) => {
        e.preventDefault()
        dragCounterRef.current += 1
        setDragOver(true)
      }}
      onDragOver={(e) => {
        e.preventDefault()
      }}
      onDragLeave={() => {
        dragCounterRef.current = Math.max(0, dragCounterRef.current - 1)
        if (dragCounterRef.current === 0) setDragOver(false)
      }}
      onDrop={(e) => void handleDropFolder(e)}
      className="relative flex h-full flex-col overflow-hidden"
    >
      {/* Hidden native inputs for D38 instant multi-file & folder picking */}
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        data-composer-file-input
        onChange={(e) => void handleFileInputChange(e, false)}
      />
      <input
        ref={folderInputRef}
        type="file"
        multiple
        // @ts-expect-error non-standard webkitdirectory attribute for browser/WebView folder pick
        webkitdirectory=""
        className="hidden"
        data-composer-folder-input
        onChange={(e) => void handleFileInputChange(e, true)}
      />

      {/* D31 + D39-3 Group Chat Header Strip (non-persistent overlays for Members & Tasks) */}
      {activeGroup && activeSessionId && (
        <div
          data-slot="group-chat-header"
          className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-page px-5"
        >
          <div className="flex min-w-0 items-center gap-2">
            <GroupAvatar
              name={activeGroup.display_name}
              members={activeGroupMembers.map((m) => ({
                id: m.bot_id,
                name: m.display_name,
                colorToken: m.color_token,
                customAvatar: getCustomAvatar(customAvatars, 'bot', m.bot_id),
              }))}
              customAvatar={getCustomAvatar(customAvatars, 'group', activeGroup.group_id)}
              variant="header"
              isStreaming={Boolean(liveTurn)}
            />
            <GroupChatHeaderControls group={activeGroup} sessionId={activeSessionId} />
          </div>
        </div>
      )}

      {/* Drag-and-drop attachment / workspace binding overlay (D37/D38) */}
      {dragOver && (
        <div
          data-slot="workspace-drop-overlay"
          className="pointer-events-none absolute inset-3 z-20 flex flex-col items-center justify-center gap-2 rounded-[var(--r-panel)] border-2 border-dashed border-[var(--accent)] bg-surface/95 text-ink shadow-[var(--shadow-overlay)]"
        >
          <Icon name="folder" size={24} className="text-accent-ink" />
          <span className="text-[14px] font-medium">{t('chat.workspaceDropHint')}</span>
        </div>
      )}

      {/* Timeline / Cold-Start Scroll Region (P1-4: pb-14 >= 56px bottom clearance for floating pill) */}
      <div
        ref={scrollRef}
        onScroll={onScroll}
        onWheel={cancelPin}
        onPointerDown={cancelPin}
        data-slot="chat-scroll-region"
        className="flex-1 overflow-y-auto px-6 pt-8 pb-14"
        style={{ scrollPaddingBottom: 180 }}
      >
        <div
          className={
            isColdStart
              ? 'mx-auto flex min-h-full w-full flex-col justify-center gap-4'
              : 'mx-auto flex w-full flex-col gap-4'
          }
          style={{ maxWidth: 'var(--col-w)' }}
        >
          {isColdStart ? (
            <div data-slot="cold-start" className="my-auto flex flex-col items-center py-6 text-center">
              <span className="mb-4 grid size-10 place-items-center rounded-[12px] bg-ink text-page">
                <HexagonLogo size={20} />
              </span>
              <h1 className="text-[22px] font-medium tracking-[-.02em] text-ink">
                {t('chat.greetingTitle')}
              </h1>
              <p className="mt-1.5 max-w-[440px] text-[13px] text-ink-2">
                {t('chat.greetingSubtitle')}
              </p>
              <div
                className="mt-6 flex flex-wrap justify-center gap-2"
                data-slot="starter-chips"
                data-starter-mode={workspace.kind === 'unbound' ? 'unbound' : 'bound'}
              >
                {starters.map((chip, idx) => (
                  <Button
                    key={idx}
                    size="sm"
                    variant="default"
                    data-starter-chip={idx}
                    onClick={() => void handleSend(chip)}
                  >
                    <Icon name="sparkle" size={13} className="text-accent-ink" />
                    {chip}
                  </Button>
                ))}
              </div>
            </div>
          ) : (
            <>
              {entries.map((entry, entryIdx) => {
                const k = entry.kind
                if (k.kind === 'user_message') {
                  const triggerReply = (selectedText?: string | null) => {
                    if (!activeSessionId) return
                    const excerpt = (selectedText?.trim() || k.text.trim()).slice(0, 120)
                    setReplyTo(activeSessionId, {
                      target_session_id: activeSessionId,
                      target_seq: entry.seq,
                      author_display: t('common.you'),
                      excerpt,
                    })
                    textareaRef.current?.focus()
                  }
                  return (
                    <div
                      key={entry.seq}
                      data-entry-kind="user_message"
                      className="group/msg relative flex flex-col items-end gap-1.5"
                    >
                      <div className="flex max-w-[85%] items-start justify-end gap-1.5">
                        <div className="pt-1">
                          <MessageActionBar
                            text={k.text}
                            onReply={() => triggerReply()}
                            onRetry={() => void handleSend(k.text)}
                            retryDisabled={Boolean(liveTurn)}
                          />
                        </div>
                        <MessageContextMenu
                          messageKey={`user-${entry.seq}`}
                          body={k.text}
                          onQuickReply={triggerReply}
                          className="min-w-0 rounded-[18px] bg-[var(--bubble)] px-4 py-2.5 text-[14px] leading-[1.6] text-ink"
                        >
                          {k.reply_to && (
                            <div
                              data-slot="quoted-reply"
                              className="mb-1.5 rounded-[var(--r-xs)] border-l-2 border-l-[var(--accent)] bg-inset/70 px-2 py-1 text-[11.5px] text-ink-2"
                            >
                              <div className="font-medium text-ink">{k.reply_to.author_display}</div>
                              <div className="truncate text-ink-3">{k.reply_to.excerpt}</div>
                            </div>
                          )}
                          <div className="hx-md-user">
                            <MarkdownBody preserveLineBreaks>{k.text}</MarkdownBody>
                          </div>
                        </MessageContextMenu>
                      </div>
                      {k.attachments.length > 0 && (
                        <div className="flex max-w-[82%] flex-col gap-1.5">
                          {k.attachments.map((att, idx) => (
                            <AttachmentCard
                              key={idx}
                              attachment={att}
                              onOpenFile={workspace.kind !== 'unbound' ? handleOpenFileInIde : undefined}
                            />
                          ))}
                        </div>
                      )}
                    </div>
                  )
                }

                if (k.kind === 'switchover_notice') {
                  const targetBackendId = k.trace.to_backend_id ?? k.trace.from_backend_id
                  return (
                    <SwitchoverBanner
                      key={`sw-${k.trace.turn_id}-${k.trace.from_attempt_epoch}-${k.trace.to_attempt_epoch}`}
                      trace={k.trace}
                      botLabel={botName(k.trace.bot_id)}
                      targetBackendLabel={backendDisplayName(targetBackendId)}
                    />
                  )
                }

                if (k.kind === 'workspace_changed') {
                  const label =
                    k.current.kind === 'unbound'
                      ? t('chat.workspaceDetach')
                      : `${t('chat.workspaceBindApply')}: ${readableWorkspaceName(k.current, t('chat.workspaceBoundLabel'))}`
                  return (
                    <div key={entry.seq} className="sysrow justify-center text-[11.5px] text-ink-3">
                      <Icon name="folder" size={12} />
                      <span>{label}</span>
                    </div>
                  )
                }

                if (k.kind === 'system_notice') {
                  return (
                    <div
                      key={entry.seq}
                      role={k.severity === 'alert' ? 'alert' : 'status'}
                      className="rounded-[var(--r-card)] bg-inset px-3 py-2 text-[12.5px] text-ink-2"
                    >
                      {k.message}
                    </div>
                  )
                }

                // assistant_message
                const fold: ReasoningFold | null | undefined = k.reasoning_summary
                const switched = switchoverTurnIds.has(k.turn_id) || k.attempt_epoch > 1
                let retryPrompt: string | null = null
                for (let j = entryIdx - 1; j >= 0; j -= 1) {
                  const prev = entries[j].kind
                  if (prev.kind === 'user_message' && prev.text.trim()) {
                    retryPrompt = prev.text
                    break
                  }
                }

                const botObj = bots.find((b) => b.bot_id === k.bot_id)
                const triggerAssistantReply = (selectedText?: string | null) => {
                  if (!activeSessionId) return
                  const excerpt = (selectedText?.trim() || k.text.trim()).slice(0, 120)
                  setReplyTo(activeSessionId, {
                    target_session_id: activeSessionId,
                    target_seq: entry.seq,
                    author_display: botName(k.bot_id),
                    excerpt,
                  })
                  textareaRef.current?.focus()
                }

                return (
                  <article
                    key={entry.seq}
                    data-entry-kind="assistant_message"
                    className="group/msg relative flex gap-3"
                  >
                    {/* D33 32px left avatar gutter + 2px neutral rail */}
                    <div className="flex w-8 shrink-0 flex-col items-center">
                      <BotAvatarWithPresence
                        id={k.bot_id}
                        name={botName(k.bot_id)}
                        customAvatar={getCustomAvatar(customAvatars, 'bot', k.bot_id)}
                        status="idle"
                        variant="message"
                      />
                      <div className="hx-msg-rail-line mt-1.5 w-[2px] flex-1 rounded-full" />
                    </div>
                    <div className="min-w-0 flex-1 pb-1">
                      <div className="mb-1 flex items-center gap-2 text-[12px]">
                        <span className="font-medium text-ink">{botName(k.bot_id)}</span>
                        {botObj?.soul?.markdown?.startsWith('# ') && (
                          <span className="hx-role-pill max-w-[160px] truncate">
                            {botObj.soul.markdown.split('\n')[0].replace(/^#\s+/, '')}
                          </span>
                        )}
                        {switched ? (
                          <Badge variant="info" data-switchover-badge>
                            <Icon name="bolt" size={11} />
                            {backendDisplayName(k.backend_id)} · {k.model_id}
                          </Badge>
                        ) : (
                          <span
                            data-message-engine-meta
                            className="inline-flex items-center gap-1 font-mono text-[11px] text-ink-3 opacity-0 transition-opacity duration-150 group-hover/msg:opacity-100 group-focus-within/msg:opacity-100"
                          >
                            <ProviderIcon iconKey={iconKeyForBackend(k.backend_id)} size={14} />
                            <span>
                              {k.backend_id} · {k.model_id}
                            </span>
                          </span>
                        )}
                        <div className="ml-auto">
                          <MessageActionBar
                            text={k.text}
                            onReply={() => triggerAssistantReply()}
                            onRetry={retryPrompt ? () => void handleSend(retryPrompt!) : undefined}
                            retryDisabled={Boolean(liveTurn)}
                          />
                        </div>
                      </div>
                      {fold && (
                        <ReasoningBlock
                          summary={fold.summary_text}
                          durationMs={fold.duration_ms}
                          tokPerSec={fold.tok_per_sec}
                        />
                      )}
                      <ToolReceiptList
                        receipts={k.tool_receipts}
                        turnId={k.turn_id}
                        forcedExpandedCalls={forcedExpandedCalls}
                        highlightedCallId={highlightedCallId}
                        onOpenFile={workspace.kind !== 'unbound' ? handleOpenFileInIde : undefined}
                      />
                      <MessageContextMenu
                        messageKey={`asst-${entry.seq}`}
                        body={k.text}
                        onQuickReply={triggerAssistantReply}
                        className="msg-body max-w-none border-0 bg-transparent p-0 text-[14px] leading-[1.6] text-ink"
                      >
                        <MarkdownBody>{k.text}</MarkdownBody>
                      </MessageContextMenu>
                    </div>
                  </article>
                )
              })}

              {/* Live streaming turn */}
              {liveTurn && (
                <article
                  data-slot="live-turn"
                  data-turn-id={liveTurn.turn_id}
                  data-attempt-epoch={liveTurn.attempt_epoch}
                  className="group/msg flex gap-3"
                >
                  <div className="flex w-8 shrink-0 flex-col items-center">
                    <BotAvatarWithPresence
                      id={liveTurn.bot_id}
                      name={botName(liveTurn.bot_id)}
                      customAvatar={getCustomAvatar(customAvatars, 'bot', liveTurn.bot_id)}
                      status="working"
                      variant="message"
                    />
                    <div className="hx-msg-rail-line mt-1.5 w-[2px] flex-1 rounded-full" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="mb-1 flex items-center gap-2 text-[12px]">
                      <span className="font-medium text-ink">{botName(liveTurn.bot_id)}</span>
                      {liveTurn.attempt_epoch > 1 || switchoverTurnIds.has(liveTurn.turn_id) ? (
                        <Badge variant="info" data-switchover-badge>
                          <Icon name="bolt" size={11} />
                          {backendDisplayName(liveTurn.backend_id)} · {liveTurn.model_id}
                        </Badge>
                      ) : (
                        <span
                          data-message-engine-meta
                          className="font-mono text-[11px] text-ink-3 opacity-0 transition-opacity duration-150 group-hover/msg:opacity-100 group-focus-within/msg:opacity-100"
                        >
                          {liveTurn.backend_id} · {liveTurn.model_id}
                        </span>
                      )}
                    </div>
                    {liveTurn.reasoning && (
                      <ReasoningBlock
                        summary={liveTurn.reasoning}
                        durationMs={liveTurn.reasoning_elapsed_ms}
                        tokPerSec={liveTurn.live_tok_per_sec}
                        live
                      />
                    )}
                    <ToolReceiptList
                      receipts={liveTurn.tool_receipts}
                      turnId={liveTurn.turn_id}
                      forcedExpandedCalls={forcedExpandedCalls}
                      highlightedCallId={highlightedCallId}
                      onOpenFile={workspace.kind !== 'unbound' ? handleOpenFileInIde : undefined}
                    />
                    {liveTurn.text ? (
                      <div className="msg-body live max-w-none border-0 bg-transparent p-0 text-[14px] leading-[1.6] text-ink">
                        <MarkdownBody>{liveTurn.text}</MarkdownBody>
                      </div>
                    ) : (
                      <div role="status" className="inline-flex items-center gap-2 text-[12.5px] text-ink-2">
                        <PixelGrid />
                        <Shimmer>{t('chat.reasoningLive')}</Shimmer>
                      </div>
                    )}
                  </div>
                </article>
              )}
            </>
          )}

          {inlineError && (
            <InlineError
              data-slot="session-inline-error"
              title={inlineError.error.message}
              code={inlineError.error.code}
              details={inlineError.error.details}
              actions={renderRecoveryActions(inlineError.error)}
              onRetry={inlineError.error.retryable ? () => void handleSend() : undefined}
              retryLabel={inlineError.error.retryable ? t('common.retry') : undefined}
            />
          )}
        </div>
      </div>

      {/* Floating Composer + Centered Scroll-to-Bottom Pill */}
      <div className="relative shrink-0 px-6 pb-4">
        {skipMotion ? (
          showScrollButton &&
          !isColdStart && (
            <div className="pointer-events-none absolute -top-11 right-0 left-0 z-10 flex justify-center">
              <button
                type="button"
                data-slot="scroll-to-bottom-pill"
                aria-label={t('chat.scrollToBottom')}
                onClick={scrollToBottom}
                className="hx-focus hx-press pointer-events-auto inline-flex cursor-pointer items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-[12px] font-medium text-ink shadow-[var(--shadow-overlay)] hover:bg-hover"
              >
                <Icon name="arrow-down" size={13} className="text-ink-2" />
                <span>{hasNewContent ? t('chat.scrollToLatest') : t('chat.scrollToBottom')}</span>
              </button>
            </div>
          )
        ) : (
          <AnimatePresence>
            {showScrollButton && !isColdStart && (
              <div className="pointer-events-none absolute -top-11 right-0 left-0 z-10 flex justify-center">
                <motion.button
                  type="button"
                  data-slot="scroll-to-bottom-pill"
                  aria-label={t('chat.scrollToBottom')}
                  initial={{ opacity: 0, y: 6 }}
                  animate={{ opacity: 1, y: 0 }}
                  exit={{ opacity: 0, y: 4 }}
                  transition={{ duration: 0.15, ease: [0.2, 0.8, 0.2, 1] }}
                  onClick={scrollToBottom}
                  className="hx-focus hx-press pointer-events-auto inline-flex cursor-pointer items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-[12px] font-medium text-ink shadow-[var(--shadow-overlay)] hover:bg-hover"
                >
                  <Icon name="arrow-down" size={13} className="text-ink-2" />
                  <span>{hasNewContent ? t('chat.scrollToLatest') : t('chat.scrollToBottom')}</span>
                </motion.button>
              </div>
            )}
          </AnimatePresence>
        )}

        <div
          data-composer
          className="composer-box relative mx-auto flex w-full flex-col gap-2 rounded-[18px] bg-surface p-3 shadow-[var(--shadow-raised)]"
          style={{ maxWidth: 'var(--col-w)' }}
        >
          {/* @ mention popover (keyboard navigable: ↑/↓/Enter/Tab/Esc) */}
          {mentionQuery !== null && (
            <div
              role="listbox"
              data-slot="mention-popover"
              aria-label={t('chat.attachMention')}
              className="absolute bottom-full left-3 z-40 mb-2 w-64 rounded-[12px] border border-line-strong bg-surface p-1.5 opacity-100 shadow-[var(--shadow-overlay)]"
            >
              {filteredMentions.length === 0 ? (
                <div className="px-2.5 py-2 text-[12px] text-ink-3">{t('chat.mentionEmpty')}</div>
              ) : (
                filteredMentions.map((b, idx) => {
                  const selected = idx === activeMentionIdx
                  return (
                    <div key={b.bot_id}>
                      <button
                        id={`mention-opt-${idx}`}
                        role="option"
                        aria-selected={selected}
                        data-mention-option={b.bot_id}
                        type="button"
                        onMouseEnter={() => setPopoverActiveIndex(idx)}
                        onClick={() => insertMention(b.bot_id, b.display_name)}
                        className={[
                          'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[13px]',
                          selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                        ].join(' ')}
                      >
                        <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                        <span className="truncate">@{b.display_name}</span>
                      </button>
                      {idx === recentMentionSplitIndex && (
                        <div className="my-1 border-t border-line-soft" data-slot="mention-recency-divider" />
                      )}
                    </div>
                  )
                })
              )}
              <div className="border-t border-line-soft px-2 pt-1.5 pb-0.5 text-[11px] text-ink-2">
                {t('chat.popoverKeyboardHint')}
              </div>
            </div>
          )}

          {/* # path popover (real workspace honesty + keyboard navigable: ↑/↓/Enter/Tab/Esc) */}
          {pathQuery !== null && (
            <div
              role="listbox"
              data-slot="path-popover"
              aria-label={t('chat.attachPath')}
              className="absolute bottom-full left-3 z-40 mb-2 w-80 rounded-[12px] border border-line-strong bg-surface p-1.5 opacity-100 shadow-[var(--shadow-overlay)]"
            >
              {workspace.kind === 'unbound' ? (
                <div className="flex flex-col gap-2 p-2" data-slot="path-unbound-guide">
                  <p className="text-[12px] leading-[1.45] text-ink-2">{t('chat.pathUnboundHint')}</p>
                  {!isTauriMode && (
                    <p className="text-[11px] text-ink-2" data-slot="path-demo-hint">
                      {t('chat.pathDemoModeHint')}
                    </p>
                  )}
                  <button
                    id="path-opt-0"
                    role="option"
                    aria-selected={activePathIdx === 0}
                    data-path-bind-dir-btn
                    type="button"
                    onClick={() => void triggerBindFromPathPopover()}
                    className={[
                      'hx-focus flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 text-left text-[12.5px] font-medium text-accent-ink',
                      activePathIdx === 0 ? 'bg-hover' : 'hover:bg-hover',
                    ].join(' ')}
                  >
                    <Icon name="folder" size={14} />
                    <span>{t('chat.pathBindDirectoryAction')}</span>
                  </button>
                </div>
              ) : (
                <>
                  {!isTauriMode && (
                    <div
                      data-slot="path-demo-hint"
                      className="mb-1 rounded-[var(--r-xs)] bg-inset px-2 py-1 text-[11px] text-ink-2"
                    >
                      {t('chat.pathDemoModeHint')}
                    </div>
                  )}
                  {pathOptions.length === 0 ? (
                    <div className="px-2.5 py-2 text-[12px] text-ink-2">{t('chat.pathBoundEmptyHint')}</div>
                  ) : (
                    pathOptions.map((opt, idx) => {
                      if (opt.kind !== 'path') return null
                      const selected = idx === activePathIdx
                      return (
                        <button
                          key={opt.id}
                          id={`path-opt-${idx}`}
                          role="option"
                          aria-selected={selected}
                          data-path-option={opt.path}
                          type="button"
                          onMouseEnter={() => setPopoverActiveIndex(idx)}
                          onClick={() => insertPathRef(opt.path)}
                          className={[
                            'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left font-mono text-[12px]',
                            selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                          ].join(' ')}
                        >
                          <FileTypeIcon name={opt.path} kind="file" size={14} />
                          <span className="truncate">{opt.path}</span>
                        </button>
                      )
                    })
                  )}
                </>
              )}
              <div className="border-t border-line-soft px-2 pt-1.5 pb-0.5 text-[11px] text-ink-2">
                {t('chat.popoverKeyboardHint')}
              </div>
            </div>
          )}

          {/* Top Inline Capsule Row: Target + WorkspaceScope + Engine */}
          <div className="flex flex-wrap items-center gap-1.5">
            {/* Target Bot/Group Capsule */}
            <Popover
              open={openComposerPopover === 'target'}
              onOpenChange={(open) =>
                setComposerPopover(open ? 'target' : openComposerPopoverRef.current === 'target' ? null : openComposerPopoverRef.current)
              }
            >
              <PopoverTrigger asChild>
                <Button size="xs" variant="quiet" data-target-capsule>
                  <Icon name={target?.kind === 'group_chat' ? 'users' : 'bot'} size={12} />
                  <span>{targetName}</span>
                  <Icon name="chevron-down" size={11} className="text-ink-3" />
                </Button>
              </PopoverTrigger>
              <PopoverContent
                align="start"
                className="w-64 p-1.5"
                data-slot="target-popover"
                onCloseAutoFocus={handleComposerPopoverCloseAutoFocus}
              >
                {!isColdStart && (
                  <div className="mb-1 rounded-[var(--r-xs)] bg-inset px-2 py-1 text-[11px] text-ink-2">
                    {t('chat.targetNewSessionHint')}
                  </div>
                )}
                <div className="px-2 py-1 text-[11px] text-ink-3">{t('bots.sectionBots')}</div>
                {bots.map((b) => {
                  const isCurrent = target?.kind === 'direct_bot' && target.bot_id === b.bot_id
                  return (
                    <button
                      key={b.bot_id}
                      type="button"
                      data-target-option-bot={b.bot_id}
                      data-target-active={isCurrent ? 'true' : undefined}
                      aria-current={isCurrent ? 'true' : undefined}
                      onClick={() => handleTargetPick({ kind: 'direct_bot', bot_id: b.bot_id }, b.display_name)}
                      className={[
                        'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover',
                        isCurrent ? 'bg-hover font-medium text-ink' : 'text-ink-2 hover:text-ink',
                      ].join(' ')}
                    >
                      <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                      <span className="min-w-0 flex-1 truncate">{b.display_name}</span>
                      {isCurrent ? (
                        <Icon name="check" size={13} className="shrink-0 text-accent-ink" />
                      ) : !isColdStart ? (
                        <span className="shrink-0 text-[10.5px] text-ink-3" data-target-new-session>
                          {t('chat.targetNewSessionTag')}
                        </span>
                      ) : null}
                    </button>
                  )
                })}
                {groups.length > 0 && (
                  <>
                    <div className="mt-1 border-t border-line-soft px-2 pt-1.5 pb-1 text-[11px] text-ink-3">
                      {t('bots.sectionGroups')}
                    </div>
                    {groups.map((g) => {
                      const isCurrent = target?.kind === 'group_chat' && target.group_id === g.group_id
                      return (
                        <button
                          key={g.group_id}
                          type="button"
                          data-target-option-group={g.group_id}
                          data-target-active={isCurrent ? 'true' : undefined}
                          aria-current={isCurrent ? 'true' : undefined}
                          onClick={() => handleTargetPick({ kind: 'group_chat', group_id: g.group_id }, g.display_name)}
                          className={[
                            'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12.5px] hover:bg-hover',
                            isCurrent ? 'bg-hover/70 font-medium text-ink' : 'text-ink-2 hover:text-ink',
                          ].join(' ')}
                        >
                          <Icon name="users" size={14} className="text-ink-2" />
                          <span className="min-w-0 flex-1 truncate">{g.display_name}</span>
                          {isCurrent ? (
                            <Icon name="check" size={13} className="shrink-0 text-accent-ink" />
                          ) : !isColdStart ? (
                            <span className="shrink-0 text-[10.5px] text-ink-3" data-target-new-session>
                              {t('chat.targetNewSessionTag')}
                            </span>
                          ) : null}
                        </button>
                      )
                    })}
                  </>
                )}
              </PopoverContent>
            </Popover>

            {/* WorkspaceScope Capsule (W2-R2-FIX-UI #5: readable display_name only; never expose internal scope_id hashes) */}
            <Popover
              open={openComposerPopover === 'workspace'}
              onOpenChange={(open) =>
                setComposerPopover(
                  open ? 'workspace' : openComposerPopoverRef.current === 'workspace' ? null : openComposerPopoverRef.current,
                )
              }
            >
              {workspace.kind === 'unbound' ? (
                <PopoverTrigger asChild>
                  <Button size="xs" variant="quiet" data-workspace-capsule>
                    <Icon name="folder" size={12} />
                    <span>{t('chat.workspaceUnbound')}</span>
                  </Button>
                </PopoverTrigger>
              ) : (
                <Tooltip open={openComposerPopover === 'workspace' ? false : undefined}>
                  <TooltipTrigger asChild>
                    <PopoverTrigger asChild>
                      <Button size="xs" variant="quiet" data-workspace-capsule>
                        <Icon name="folder" size={12} />
                        <span className="font-mono" data-workspace-display-name>
                          {readableWorkspaceName(workspace, t('chat.workspaceBoundLabel'))}
                        </span>
                        {workspace.kind === 'git_repo' && workspace.branch && (
                          <span className="inline-flex items-center gap-0.5 font-mono text-[11px] text-ink-2">
                            <Icon name="branch" size={11} />
                            {workspace.branch}
                          </span>
                        )}
                        {workspace.kind === 'git_repo' && workspace.dirty_count > 0 && (
                          <span className="text-[11px] text-orange-ink">
                            {workspace.dirty_count === 1
                              ? t('chat.workspaceDirtyOne', { count: workspace.dirty_count })
                              : t('chat.workspaceDirty', { count: workspace.dirty_count })}
                          </span>
                        )}
                      </Button>
                    </PopoverTrigger>
                  </TooltipTrigger>
                  <TooltipContent data-workspace-scope-tooltip>
                    {t('chat.workspaceScopeTooltip', {
                      name: readableWorkspaceName(workspace, t('chat.workspaceBoundLabel')),
                    })}
                  </TooltipContent>
                </Tooltip>
              )}
              <PopoverContent
                align="start"
                className="max-h-[70vh] w-[360px] overflow-y-auto p-3"
                data-slot="workspace-popover"
                onCloseAutoFocus={handleComposerPopoverCloseAutoFocus}
              >
                <div className="mb-2 flex items-center justify-between gap-2">
                  <span className="text-[12.5px] font-medium text-ink">{t('chat.workspaceBindPrompt')}</span>
                </div>

                <div className="flex flex-col gap-2.5">
                  <Button
                    size="xs"
                    variant="primary"
                    loading={pickingWorkspace}
                    data-workspace-pick-btn
                    onClick={async () => {
                      const res = await pickAndBindWorkspace(activeSessionId)
                      if (res?.status === 'bound') {
                        setComposerPopover(null)
                      }
                    }}
                    className="w-full justify-center"
                  >
                    <Icon name="folder" size={12} />
                    {t('chat.workspacePickFolder')}
                  </Button>

                  <div className="flex flex-col gap-1" data-slot="trusted-workspace-list">
                    <div className="text-[11px] font-medium text-ink-2">
                      {t('chat.workspaceTrustedHeading')}
                    </div>
                    {trustedWorkspaces.length === 0 ? (
                      <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2">
                        {t('chat.workspaceEmptyTrusted')}
                      </div>
                    ) : (
                      trustedWorkspaces.map((ws) => {
                        const isCurrent = workspace.kind !== 'unbound' && workspace.scope_id === ws.scope_id
                        const label = readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))
                        return (
                          <div
                            key={ws.scope_id}
                            className="flex items-center gap-1 rounded-[7px] pr-1 hover:bg-hover"
                          >
                            <button
                              type="button"
                              data-trusted-workspace={ws.scope_id}
                              onClick={() => {
                                if (!activeSessionId) return
                                void bindWorkspace(activeSessionId, ws)
                                setComposerPopover(null)
                              }}
                              className="hx-focus flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[12px] text-ink"
                            >
                              <Icon name="folder" size={13} className="shrink-0 text-ink-2" />
                              <span className="min-w-0 flex-1 truncate font-mono">{label}</span>
                              {ws.kind === 'git_repo' && ws.branch && (
                                <span className="font-mono text-[11px] text-ink-2">{ws.branch}</span>
                              )}
                              {isCurrent && <Icon name="check" size={12} className="shrink-0 text-accent-ink" />}
                            </button>
                            <IconButton
                              label={t('chat.workspaceUnbindPersistentAria', { name: label })}
                              size="sm"
                              loading={unbindingWorkspaceId === ws.scope_id}
                              disabled={unbindingWorkspaceId !== null}
                              data-workspace-unbind-persistent={ws.scope_id}
                              onClick={() => void unbindWorkspace(ws.scope_id)}
                            >
                              <Icon name="trash" size={12} />
                            </IconButton>
                          </div>
                        )
                      })
                    )}
                  </div>

                  {workspace.kind === 'git_repo' && (
                    <WorktreeGitHubPanel
                      workspace={workspace}
                      compact
                      onOpenSidecarGit={() => {
                        setComposerPopover(null)
                        setSidecarTab('git')
                        setSidecarOpen(true)
                      }}
                    />
                  )}

                  {workspace.kind !== 'unbound' && activeSessionId && (
                    <Button
                      size="xs"
                      variant="ghost"
                      className="justify-start text-red-ink"
                      data-workspace-unbind-btn
                      onClick={() => {
                        void detachWorkspace(activeSessionId)
                        setComposerPopover(null)
                      }}
                    >
                      <Icon name="close" size={12} />
                      {t('chat.workspaceDetachSession')}
                    </Button>
                  )}

                  {isTauriMode ? (
                    <div
                      role="note"
                      data-slot="workspace-tauri-hint"
                      className="rounded-[var(--r-xs)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2"
                    >
                      {t('chat.workspaceDropOrPickHint')}
                    </div>
                  ) : (
                    <form
                      className="flex gap-1.5 border-t border-line-soft pt-2"
                      onSubmit={(e) => {
                        e.preventDefault()
                        if (!activeSessionId || !workspaceInput.trim()) return
                        void bindWorkspace(activeSessionId, makeDemoWorkspaceFromPath(workspaceInput))
                        setWorkspaceInput('')
                        setComposerPopover(null)
                      }}
                    >
                      <Input
                        value={workspaceInput}
                        onChange={(e) => setWorkspaceInput(e.target.value)}
                        placeholder={t('chat.workspaceBindPlaceholder')}
                        aria-label={t('chat.workspaceBindPlaceholder')}
                        data-workspace-path-input
                        className="h-7 font-mono text-[12px]"
                      />
                      <Button size="xs" variant="primary" type="submit" data-workspace-bind-submit>
                        {t('chat.workspaceBindApply')}
                      </Button>
                    </form>
                  )}
                </div>
              </PopoverContent>
            </Popover>

            {workspace.kind !== 'unbound' && activeSessionId && (
              <IconButton
                label={t('chat.workspaceDetach')}
                size="sm"
                onClick={() => void detachWorkspace(activeSessionId)}
              >
                <Icon name="close" size={12} />
              </IconButton>
            )}

            {/* Group Reply Target Selector (group chats only) */}
            {activeGroup && activeSessionId && (
              <GroupReplyTargetControl
                members={activeGroupMembers}
                target={groupReplyTarget}
                onChange={(nextTarget) => setGroupReplyTarget(activeSessionId, nextTarget)}
              />
            )}

            {/* Unified Agent -> Model -> Reasoning Effort Picker (D34, D35; preserves backend-popover selectors) */}
            <UnifiedModelPickerPopover
              sessionId={activeSessionId}
              backends={backends}
              activeBackend={activeBackend}
              activeModel={activeModel}
              liveTurnActive={Boolean(liveTurn)}
              open={openComposerPopover === 'backend'}
              onOpenChange={(open) =>
                setComposerPopover(
                  open
                    ? 'backend'
                    : openComposerPopoverRef.current === 'backend'
                      ? null
                      : openComposerPopoverRef.current,
                )
              }
              onCloseAutoFocus={handleComposerPopoverCloseAutoFocus}
              onSelect={(backendId, modelId, policy) => void handleBackendSelect(backendId, modelId, policy)}
            />
          </div>

          {/* Quoted Quick Reply Bar (D29-11 + ReplyReference) */}
          {activeSessionId && activeReplyTo && (
            <QuickReplyBar replyTo={activeReplyTo} onClear={() => setReplyTo(activeSessionId, null)} />
          )}

          {/* D38 3-Tier Rich Attachment Tray (Images + Lightbox / Docs + IDE Preview / Folders) */}
          {activeSessionId && richAttachments.length > 0 && (
            <ComposerAttachmentTray
              attachments={richAttachments}
              onRemove={(id) => removeRichAttachment(activeSessionId, id)}
              onPreviewText={(virtualPath, content) => openVirtualPreviewFile(virtualPath, content)}
            />
          )}

          {/* Attached Web Reference & File Reference Cards */}
          {attachments.length > 0 && (
            <div className="flex flex-col gap-1.5" data-slot="composer-attachments">
              {attachments.map((att, idx) => (
                <AttachmentCard
                  key={idx}
                  attachment={att}
                  onRemove={activeSessionId ? () => removeAttachment(activeSessionId, idx) : undefined}
                  onOpenFile={workspace.kind !== 'unbound' ? handleOpenFileInIde : undefined}
                />
              ))}
            </div>
          )}

          {/* Collapsed Long-Paste Capsules (>= 15 lines OR >= 1500 chars, isolated per session) */}
          {pastedSnippets.length > 0 && (
            <div className="flex flex-col gap-1.5" data-slot="composer-paste-capsules">
              {pastedSnippets.map((snippet) => {
                const previewOpen = Boolean(expandedPastePreviewIds[snippet.id])
                const lineLabel =
                  snippet.lineCount === 1
                    ? t('chat.pasteLineOne', { count: snippet.lineCount })
                    : t('chat.pasteLineOther', { count: snippet.lineCount })
                const charLabel =
                  snippet.charCount === 1
                    ? t('chat.countCharOne', { count: snippet.charCount })
                    : t('chat.countCharOther', { count: snippet.charCount })
                const kindLabel = snippet.isCode ? t('chat.pasteCodeLabel') : t('chat.pasteTextLabel')
                return (
                  <div
                    key={snippet.id}
                    data-paste-capsule={snippet.id}
                    className="rounded-[var(--r-card)] bg-inset shadow-[inset_0_0_0_1px_var(--line)]"
                  >
                    <div className="flex flex-wrap items-center gap-1.5 px-2.5 py-1.5 text-[12px]">
                      <Icon
                        name={snippet.isCode ? 'file-code' : 'file-text'}
                        size={14}
                        className="shrink-0 text-ink-2"
                      />
                      <span className="font-medium text-ink">{kindLabel}</span>
                      <span className="font-mono text-[11px] text-ink-2 tabular-nums">
                        · {lineLabel} · {charLabel}
                      </span>
                      <div className="ml-auto flex items-center gap-1">
                        <Button
                          type="button"
                          size="xs"
                          variant="ghost"
                          data-paste-preview={snippet.id}
                          aria-expanded={previewOpen}
                          onClick={() =>
                            setExpandedPastePreviewIds((prev) => ({
                              ...prev,
                              [snippet.id]: !prev[snippet.id],
                            }))
                          }
                        >
                          <Icon name={previewOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                          <span>{previewOpen ? t('chat.pasteHidePreview') : t('chat.pasteShowPreview')}</span>
                        </Button>
                        <Button
                          type="button"
                          size="xs"
                          variant="ghost"
                          data-paste-expand={snippet.id}
                          onClick={() => handleExpandPastedSnippet(snippet)}
                        >
                          <Icon name="expand" size={11} />
                          <span>{t('chat.pasteExpandIntoInput')}</span>
                        </Button>
                        <IconButton
                          label={t('chat.pasteRemove')}
                          size="sm"
                          data-paste-remove={snippet.id}
                          onClick={() => {
                            if (!activeSessionId) return
                            removePastedSnippet(activeSessionId, snippet.id)
                            setExpandedPastePreviewIds((prev) => {
                              if (!(snippet.id in prev)) return prev
                              const next = { ...prev }
                              delete next[snippet.id]
                              return next
                            })
                          }}
                        >
                          <Icon name="close" size={12} />
                        </IconButton>
                      </div>
                    </div>
                    {previewOpen && (
                      <div
                        data-paste-preview-body={snippet.id}
                        className="max-h-48 overflow-auto border-t border-line-soft bg-page px-3 py-2"
                      >
                        <pre className="mono m-0 whitespace-pre-wrap break-words text-[11.5px] leading-[1.5] text-ink">
                          {snippet.text}
                        </pre>
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          )}

          {/* Auto-growing Textarea (Write mode) or Rendered Markdown Preview */}
          {composerMode === 'preview' ? (
            <div
              role="region"
              aria-label={t('chat.composerPreviewAria')}
              data-slot="composer-preview"
              className="min-h-[44px] max-h-[220px] overflow-y-auto rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[14px] leading-[1.6] text-ink"
            >
              {previewText.trim().length === 0 ? (
                <p className="m-0 text-[13px] text-ink-3" data-slot="composer-preview-empty">
                  {t('chat.composerPreviewEmpty')}
                </p>
              ) : (
                <div className="hx-md-user">
                  <MarkdownBody preserveLineBreaks>{previewText}</MarkdownBody>
                </div>
              )}
            </div>
          ) : (
            <textarea
              ref={textareaRef}
              data-composer-input
              rows={2}
              value={draft}
              aria-activedescendant={activeDescendantId}
              onChange={(e) => handleDraftChange(e.target.value)}
              onSelect={(e) => {
                const targetEl = e.currentTarget
                savedSelectionRef.current = {
                  start: targetEl.selectionStart ?? 0,
                  end: targetEl.selectionEnd ?? 0,
                }
              }}
              onPaste={(e) => {
                if (!activeSessionId) return
                // D38: Clipboard image paste (⌘V) takes priority when clipboard carries image binaries.
                const pastedImages = extractClipboardImages(e.clipboardData)
                if (pastedImages.length > 0) {
                  e.preventDefault()
                  void ingestCandidates(collectFromFileList(pastedImages))
                  return
                }
                const pasted = e.clipboardData?.getData('text/plain') ?? ''
                if (!pasted || !shouldCollapsePaste(pasted)) {
                  // Short paste (< 15 lines AND < 1500 chars) passes through natively without preventDefault().
                  return
                }
                e.preventDefault()
                const { normalized, lineCount, charCount } = getPasteMetrics(pasted)
                addPastedSnippet(activeSessionId, {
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

                // P0-3: Full keyboard navigation inside @ mention popover.
                if (mentionQuery !== null) {
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    setMentionQuery(null)
                    return
                  }
                  if (e.key === 'ArrowDown') {
                    e.preventDefault()
                    if (filteredMentions.length > 0) {
                      setPopoverActiveIndex((i) => (i + 1) % filteredMentions.length)
                    }
                    return
                  }
                  if (e.key === 'ArrowUp') {
                    e.preventDefault()
                    if (filteredMentions.length > 0) {
                      setPopoverActiveIndex((i) => (i - 1 + filteredMentions.length) % filteredMentions.length)
                    }
                    return
                  }
                  if (e.key === 'Enter' || e.key === 'Tab') {
                    e.preventDefault()
                    const picked = activeMentionIdx >= 0 ? filteredMentions[activeMentionIdx] : null
                    if (picked) {
                      insertMention(picked.bot_id, picked.display_name)
                    } else {
                      setMentionQuery(null)
                    }
                    return
                  }
                }

                // P0-3: Full keyboard navigation inside # path popover.
                if (pathQuery !== null) {
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    setPathQuery(null)
                    return
                  }
                  if (e.key === 'ArrowDown') {
                    e.preventDefault()
                    if (pathOptions.length > 0) {
                      setPopoverActiveIndex((i) => (i + 1) % pathOptions.length)
                    }
                    return
                  }
                  if (e.key === 'ArrowUp') {
                    e.preventDefault()
                    if (pathOptions.length > 0) {
                      setPopoverActiveIndex((i) => (i - 1 + pathOptions.length) % pathOptions.length)
                    }
                    return
                  }
                  if (e.key === 'Enter' || e.key === 'Tab') {
                    e.preventDefault()
                    const picked = activePathIdx >= 0 ? pathOptions[activePathIdx] : null
                    if (picked?.kind === 'bind_workspace') {
                      void triggerBindFromPathPopover()
                    } else if (picked?.kind === 'path') {
                      insertPathRef(picked.path)
                    } else {
                      setPathQuery(null)
                    }
                    return
                  }
                }

                const selStart = e.currentTarget.selectionStart ?? draft.length
                const selEnd = e.currentTarget.selectionEnd ?? draft.length

                // W2-UI-MARKDOWN-COMPOSER (Feature 3): Restrained Markdown formatting shortcuts
                // scoped strictly to focused composer textarea (mod+B bold, mod+I italic, mod+E code).
                const hasMod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey
                if (hasMod && !e.altKey && !e.shiftKey) {
                  const keyLower = e.key.toLowerCase()
                  if (keyLower === 'b') {
                    e.preventDefault()
                    e.stopPropagation()
                    applyComposerEdit(toggleWrapSelection(draft, selStart, selEnd, '**'))
                    return
                  }
                  if (keyLower === 'i') {
                    e.preventDefault()
                    e.stopPropagation()
                    applyComposerEdit(toggleWrapSelection(draft, selStart, selEnd, '*'))
                    return
                  }
                  if (keyLower === 'e') {
                    e.preventDefault()
                    e.stopPropagation()
                    applyComposerEdit(toggleCodeFormatting(draft, selStart, selEnd))
                    return
                  }
                }

                // Auto-complete opening fenced code blocks on Enter / Shift+Enter when caret sits
                // at the end of a line-start ``` or ```lang line.
                if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey && !e.altKey) {
                  const fenceEdit = tryAutoCompleteCodeFenceOnEnter(draft, selStart, selEnd)
                  if (fenceEdit) {
                    e.preventDefault()
                    applyComposerEdit(fenceEdit)
                    return
                  }
                }

                // Respect IME composition state strictly (never prematurely send during CJK composition).
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault()
                  void handleSend()
                }
              }}
              placeholder={t('chat.composerPlaceholder')}
              aria-label={t('chat.composerPlaceholder')}
              className="w-full resize-none border-0 bg-transparent text-[14px] leading-[1.55] text-ink outline-none placeholder:text-ink-3"
            />
          )}

          {/* Bottom Composer Controls (clean: single + menu, zero duplicate icons, zero fake context %) */}
          <div className="flex items-center gap-1.5" data-slot="composer-bottom-bar">
            <Popover
              open={openComposerPopover === 'attach'}
              onOpenChange={(open) =>
                setComposerPopover(open ? 'attach' : openComposerPopoverRef.current === 'attach' ? null : openComposerPopoverRef.current)
              }
            >
              <PopoverTrigger asChild>
                <IconButton
                  label={t('chat.attachMenu')}
                  size="sm"
                  data-composer-attach-btn
                  onClick={(e) => {
                    if (e.shiftKey) {
                      e.preventDefault()
                      setComposerPopover(null)
                      folderInputRef.current?.click()
                    }
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault()
                    folderInputRef.current?.click()
                  }}
                >
                  <Icon name="plus" size={15} />
                </IconButton>
              </PopoverTrigger>
              <PopoverContent
                align="start"
                className="w-56 p-1.5"
                data-slot="attach-popover"
                onCloseAutoFocus={handleComposerPopoverCloseAutoFocus}
              >
                <button
                  type="button"
                  data-attach-upload-files
                  onClick={() => {
                    setComposerPopover(null)
                    fileInputRef.current?.click()
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="clip" size={14} className="text-ink-2" />
                  <span>{t('attachments.uploadFiles')}</span>
                </button>
                <button
                  type="button"
                  data-attach-upload-folder
                  onClick={() => {
                    setComposerPopover(null)
                    folderInputRef.current?.click()
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="folder" size={14} className="text-ink-2" />
                  <span>{t('attachments.uploadFolder')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    suppressCloseAutoFocusRef.current = true
                    setComposerPopover(null)
                    setPathQuery('')
                    textareaRef.current?.focus()
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="file" size={14} className="text-ink-2" />
                  <span>{t('chat.attachPath')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    suppressCloseAutoFocusRef.current = true
                    setComposerPopover(null)
                    setMentionQuery('')
                    textareaRef.current?.focus()
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="bot" size={14} className="text-ink-2" />
                  <span>{t('chat.attachMention')}</span>
                </button>
                <button
                  type="button"
                  data-attach-bind-dir
                  onClick={() => {
                    setComposerPopover('workspace')
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="folder" size={14} className="text-ink-2" />
                  <span>{t('chat.attachBindDir')}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setComposerPopover(null)
                    setSidecarOpen(true)
                    setBrowserAnnotateMode(true)
                  }}
                  className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-[12.5px] hover:bg-hover"
                >
                  <Icon name="crosshair" size={14} className="text-ink-2" />
                  <span>{t('chat.attachOpenBrowser')}</span>
                </button>
              </PopoverContent>
            </Popover>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  size="xs"
                  variant={composerMode === 'preview' ? 'default' : 'quiet'}
                  data-composer-mode-toggle
                  aria-pressed={composerMode === 'preview'}
                  aria-label={
                    composerMode === 'preview'
                      ? t('chat.composerWriteTooltip')
                      : t('chat.composerPreviewTooltip')
                  }
                  onClick={handleToggleComposerMode}
                >
                  <Icon name={composerMode === 'preview' ? 'edit' : 'vision'} size={13} />
                  <span>{composerMode === 'preview' ? t('chat.composerWrite') : t('chat.composerPreview')}</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent>
                {composerMode === 'preview' ? t('chat.composerWriteTooltip') : t('chat.composerPreviewTooltip')}
              </TooltipContent>
            </Tooltip>

            {activeSessionId && (
              <PermissionShieldControl
                mode={permissionMode}
                onChange={(mode) => setPermissionMode(activeSessionId, mode)}
              />
            )}

            <div className="ml-auto flex items-center gap-1.5">
              {activeSessionId && (
                <ContextRingTrigger
                  usage={snapshot?.context_usage}
                  onCompact={() => compactSessionContext(activeSessionId)}
                />
              )}
              <VoiceMicButton
                configuredModelId={voiceConfig.activeModelId}
                onOpenVoiceSettings={() => openSettingsOnTab('voice')}
              />
              {liveTurn ? (
                <Button
                  size="sm"
                  variant="danger"
                  onClick={() => activeSessionId && void cancelActiveTurn(activeSessionId)}
                >
                  <Icon name="pause" size={13} />
                  {t('chat.stop')}
                </Button>
              ) : (
                <Button
                  size="sm"
                  variant="ink"
                  data-send-btn
                  disabled={!canSend}
                  onClick={() => void handleSend()}
                >
                  <Icon name="send" size={13} />
                  {t('chat.send')}
                </Button>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
