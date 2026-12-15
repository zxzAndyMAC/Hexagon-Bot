// P0-6 ChatMessageItem & LiveTurnMessageItem (D33 two-column 32px avatar rail + group surface card + D30-5 bottom-right actions).
import { useTranslation } from 'react-i18next'
import type {
  Bot,
  BotId,
  ReasoningFold,
  SessionId,
  TimelineEntry,
  ToolApprovalResolution,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { iconKeyForBackend } from '@/providerIcons'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { MarkdownBody } from '@/components/MarkdownBody'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Badge } from '@/components/ui/badge'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { PixelGrid, Shimmer } from '@/components/ui/spinner'
import { MessageContextMenu } from './ChatContextMenus'
import { ThinkingBlock } from './ThinkingBlock'
import { AttachmentCard, MessageActionBar, SwitchoverBanner, ToolReceiptList } from './ChatMessageParts'
export { AttachmentCard } from './ChatMessageParts'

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
  liveTurnActive: boolean
  switched: boolean
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  resolvingToolApprovalId: string | null
  onReply: (seq: number, author: string, selectedText?: string | null, fallbackText?: string) => void
  onRetry?: (prompt: string) => void
  onOpenFile?: (path: string, line?: number) => void
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}

export function ChatMessageItem({
  entry,
  sessionId,
  isGroupChat,
  isGroupedContinuation,
  spacingClass,
  spacingKind,
  retryPrompt,
  liveTurnActive,
  switched,
  bots,
  resolveBotAvatar,
  backendDisplayName,
  forcedExpandedCalls,
  highlightedCallId,
  resolvingToolApprovalId,
  onReply,
  onRetry,
  onOpenFile,
  onResolveApproval,
}: ChatMessageItemProps) {
  const { t } = useTranslation()
  const k = entry.kind
  const botName = (id: BotId) => bots.find((b) => b.bot_id === id)?.display_name ?? id
  const timestamp = formatMessageTime(entry.timestamp_ms)

  if (k.kind === 'user_message') {
    const triggerReply = (selectedText?: string | null) =>
      onReply(entry.seq, t('common.you'), selectedText, k.text)
    return (
      <div
        data-entry-kind="user_message"
        data-turn-spacing={spacingKind}
        className={`hx-enter-subtle group/msg relative flex flex-col items-end gap-1 ${spacingClass}`}
      >
        <div className="flex max-w-[82%] flex-col items-end gap-1.5">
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

          {k.attachments.length > 0 && (
            <div className="flex flex-col items-end gap-1.5">
              {k.attachments.map((att, idx) => (
                <AttachmentCard key={idx} attachment={att} onOpenFile={onOpenFile} />
              ))}
            </div>
          )}

          <MessageActionBar
            text={k.text}
            timestampLabel={timestamp}
            onReply={() => triggerReply()}
            onRetry={onRetry ? () => onRetry(k.text) : undefined}
            retryDisabled={liveTurnActive}
          />
        </div>
      </div>
    )
  }

  if (k.kind === 'switchover_notice') {
    const targetBackendId = k.trace.to_backend_id ?? k.trace.from_backend_id
    return (
      <div className={spacingClass} data-turn-spacing={spacingKind}>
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
      <div className={`sysrow justify-center text-[11.5px] text-ink-3 ${spacingClass}`} data-turn-spacing={spacingKind}>
        <Icon name="folder" size={12} />
        <span>{label}</span>
      </div>
    )
  }

  if (k.kind === 'system_notice') {
    return (
      <div
        role={k.severity === 'alert' ? 'alert' : 'status'}
        data-turn-spacing={spacingKind}
        className={`rounded-[var(--r-card)] bg-inset px-3 py-2 text-[12.5px] text-ink-2 ${spacingClass}`}
      >
        {k.message}
      </div>
    )
  }

  const fold: ReasoningFold | null | undefined = k.reasoning_summary
  const botObj = bots.find((b) => b.bot_id === k.bot_id)
  const roleLabel = botObj?.soul?.markdown?.startsWith('# ')
    ? botObj.soul.markdown.split('\n')[0].replace(/^#\s+/, '')
    : null
  const triggerAssistantReply = (selectedText?: string | null) =>
    onReply(entry.seq, botName(k.bot_id), selectedText, k.text)

  return (
    <article
      data-entry-kind="assistant_message"
      data-turn-spacing={spacingKind}
      data-group-chat={isGroupChat ? 'true' : 'false'}
      className={`hx-enter-subtle group/msg relative grid grid-cols-[32px_minmax(0,1fr)] gap-x-3 ${spacingClass}`}
    >
      <div className="flex flex-col items-center">
        {!isGroupedContinuation ? (
          <>
            <BotAvatarWithPresence
              id={k.bot_id}
              name={botName(k.bot_id)}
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
              {botName(k.bot_id)}
            </span>
            {roleLabel && <span className="hx-role-pill max-w-[160px] truncate">{roleLabel}</span>}
            {k.routing_rationale && (
              <Badge variant="neutral" data-routing-rationale>
                {k.routing_rationale}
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
                <ProviderIcon iconKey={iconKeyForBackend(k.backend_id)} size={14} />
                <span>
                  {k.backend_id} · {k.model_id}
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
          {fold && (
            <ThinkingBlock summary={fold.summary_text} durationMs={fold.duration_ms} tokPerSec={fold.tok_per_sec} />
          )}
          <ToolReceiptList
            receipts={k.tool_receipts}
            turnId={k.turn_id}
            sessionId={sessionId}
            forcedExpandedCalls={forcedExpandedCalls}
            highlightedCallId={highlightedCallId}
            resolvingApprovalId={resolvingToolApprovalId}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
          <MessageContextMenu
            messageKey={`asst-${entry.seq}`}
            body={k.text}
            onQuickReply={triggerAssistantReply}
            className="msg-body max-w-none border-0 bg-transparent p-0"
          >
            <MarkdownBody>{k.text}</MarkdownBody>
          </MessageContextMenu>
        </div>

        <MessageActionBar
          text={k.text}
          timestampLabel={timestamp}
          onReply={() => triggerAssistantReply()}
          onRetry={retryPrompt && onRetry ? () => onRetry(retryPrompt) : undefined}
          retryDisabled={liveTurnActive}
        />
      </div>
    </article>
  )
}

export function LiveTurnMessageItem({
  liveTurn,
  sessionId,
  isGroupChat,
  switched,
  bots,
  resolveBotAvatar,
  backendDisplayName,
  forcedExpandedCalls,
  highlightedCallId,
  resolvingToolApprovalId,
  onOpenFile,
  onResolveApproval,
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
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  resolvingToolApprovalId: string | null
  onOpenFile?: (path: string, line?: number) => void
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}) {
  const { t } = useTranslation()
  const botObj = bots.find((b) => b.bot_id === liveTurn.bot_id)
  const label = botObj?.display_name ?? liveTurn.bot_id

  return (
    <article
      data-slot="live-turn"
      data-turn-id={liveTurn.turn_id}
      data-attempt-epoch={liveTurn.attempt_epoch}
      className="hx-enter-subtle group/msg mt-6 grid grid-cols-[32px_minmax(0,1fr)] gap-x-3"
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
          <span className="text-[13.5px] font-semibold tracking-[-0.01em] text-ink">{label}</span>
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
              <ProviderIcon iconKey={iconKeyForBackend(liveTurn.backend_id)} size={14} />
              <span>
                {liveTurn.backend_id} · {liveTurn.model_id}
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
            forcedExpandedCalls={forcedExpandedCalls}
            highlightedCallId={highlightedCallId}
            resolvingApprovalId={resolvingToolApprovalId}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
          {liveTurn.text ? (
            <div className="msg-body live max-w-none border-0 bg-transparent p-0">
              <MarkdownBody>{liveTurn.text}</MarkdownBody>
              <span className="hx-caret-breathe" data-streaming-caret aria-hidden="true" />
            </div>
          ) : (
            <div role="status" className="inline-flex items-center gap-2 text-[12.5px] text-ink-2">
              <PixelGrid />
              <Shimmer>{t('chat.reasoningLive')}</Shimmer>
            </div>
          )}
        </div>
      </div>
    </article>
  )
}
