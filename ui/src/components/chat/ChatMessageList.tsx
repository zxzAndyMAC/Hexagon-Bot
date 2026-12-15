// P0-6 ChatMessageList with D33 cross-speaker (24px / mt-6) vs same-speaker (6px / mt-1.5) turn spacing.
// Reused cleanly by both the primary ChatView timeline and secondary SplitChatPane views.
import { useEffect, useMemo, useRef } from 'react'
import type {
  Bot,
  BotId,
  SessionId,
  TimelineEntry,
  ToolApprovalResolution,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { ChatMessageItem, LiveTurnMessageItem } from './ChatMessageItem'

export interface LiveTurnViewModel {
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

function speakerKeyForEntry(entry: TimelineEntry): string | null {
  if (entry.kind.kind === 'user_message') return 'user'
  if (entry.kind.kind === 'assistant_message') return `bot:${entry.kind.bot_id}`
  return null
}

export function ChatMessageList({
  entries,
  liveTurn,
  sessionId,
  isGroupChat,
  bots,
  resolveBotAvatar,
  backendDisplayName,
  forcedExpandedCalls,
  highlightedCallId,
  highlightedSeq = null,
  resolvingToolApprovalId,
  onReply,
  onRetry,
  onEditAndRegenerate,
  onForkFromHere,
  onOpenFile,
  onResolveApproval,
}: {
  entries: TimelineEntry[]
  liveTurn?: LiveTurnViewModel
  sessionId: SessionId | null
  isGroupChat: boolean
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  highlightedSeq?: number | null
  resolvingToolApprovalId: string | null
  onReply: (seq: number, author: string, selectedText?: string | null, fallbackText?: string) => void
  onRetry?: (prompt: string) => void
  onEditAndRegenerate?: (seq: number, newText: string) => Promise<unknown>
  onForkFromHere?: (seq: number) => Promise<unknown>
  onOpenFile?: (path: string, line?: number) => void
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}) {
  const listRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (highlightedSeq == null || !listRef.current) return
    const target = listRef.current.querySelector<HTMLElement>(`[data-entry-seq="${highlightedSeq}"]`)
    target?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
  }, [highlightedSeq, entries.length])
  const switchoverTurnIds = useMemo(() => {
    const ids = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'switchover_notice') {
        ids.add(entry.kind.trace.turn_id)
      }
    }
    return ids
  }, [entries])

  return (
    <div ref={listRef} className="flex w-full flex-col" data-slot="chat-message-list">
      {entries.map((entry, idx) => {
        const prevEntry = idx > 0 ? entries[idx - 1] : null
        const curSpeaker = speakerKeyForEntry(entry)
        const prevSpeaker = prevEntry ? speakerKeyForEntry(prevEntry) : null
        const isSameSpeaker = Boolean(curSpeaker && prevSpeaker && curSpeaker === prevSpeaker)
        const isGroupedContinuation =
          isSameSpeaker &&
          entry.kind.kind === 'assistant_message' &&
          prevEntry?.kind.kind === 'assistant_message' &&
          entry.kind.backend_id === prevEntry.kind.backend_id &&
          entry.kind.model_id === prevEntry.kind.model_id &&
          !switchoverTurnIds.has(entry.kind.turn_id) &&
          !switchoverTurnIds.has(prevEntry.kind.turn_id)

        const spacingKind: 'first' | 'same' | 'cross' =
          idx === 0 ? 'first' : isSameSpeaker ? 'same' : 'cross'
        const spacingClass = idx === 0 ? '' : isSameSpeaker ? 'mt-1.5' : 'mt-6'

        let retryPrompt: string | null = null
        if (entry.kind.kind === 'assistant_message') {
          for (let j = idx - 1; j >= 0; j -= 1) {
            const prev = entries[j].kind
            if (prev.kind === 'user_message' && prev.text.trim()) {
              retryPrompt = prev.text
              break
            }
          }
        }

        const switched =
          entry.kind.kind === 'assistant_message' &&
          (switchoverTurnIds.has(entry.kind.turn_id) || entry.kind.attempt_epoch > 1)

        const key =
          entry.kind.kind === 'switchover_notice'
            ? `sw-${entry.kind.trace.turn_id}-${entry.kind.trace.from_attempt_epoch}-${entry.kind.trace.to_attempt_epoch}`
            : String(entry.seq)

        return (
          <ChatMessageItem
            key={key}
            entry={entry}
            sessionId={sessionId}
            isGroupChat={isGroupChat}
            isGroupedContinuation={isGroupedContinuation}
            spacingClass={spacingClass}
            spacingKind={spacingKind}
            retryPrompt={retryPrompt}
            liveTurnActive={Boolean(liveTurn)}
            switched={switched}
            bots={bots}
            resolveBotAvatar={resolveBotAvatar}
            backendDisplayName={backendDisplayName}
            forcedExpandedCalls={forcedExpandedCalls}
            highlightedCallId={highlightedCallId}
            isHighlighted={highlightedSeq === entry.seq}
            resolvingToolApprovalId={resolvingToolApprovalId}
            onReply={onReply}
            onRetry={onRetry}
            onEditAndRegenerate={onEditAndRegenerate}
            onForkFromHere={onForkFromHere}
            onOpenFile={onOpenFile}
            onResolveApproval={onResolveApproval}
          />
        )
      })}

      {liveTurn && (
        <LiveTurnMessageItem
          liveTurn={liveTurn}
          sessionId={sessionId}
          isGroupChat={isGroupChat}
          switched={liveTurn.attempt_epoch > 1 || switchoverTurnIds.has(liveTurn.turn_id)}
          bots={bots}
          resolveBotAvatar={resolveBotAvatar}
          backendDisplayName={backendDisplayName}
          forcedExpandedCalls={forcedExpandedCalls}
          highlightedCallId={highlightedCallId}
          resolvingToolApprovalId={resolvingToolApprovalId}
          onOpenFile={onOpenFile}
          onResolveApproval={onResolveApproval}
        />
      )}
    </div>
  )
}
