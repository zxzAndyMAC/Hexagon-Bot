// P0-6 + P0-10 Virtualized ChatMessageList powered by `react-virtuoso`.
// Preserves D33 cross-speaker (24px / mt-6) vs same-speaker (6px / mt-1.5) turn spacing,
// supports dynamic heights, streaming stick-to-bottom with calm jump-to-bottom pill,
// jump-to-anchor (`scrollToIndex`), and smooth 500+ message rendering.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowDown } from 'lucide-react'
import { Virtuoso, type VirtuosoHandle } from 'react-virtuoso'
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

const VIRTUAL_INITIAL_ITEM_CAP = 50

function speakerKeyForEntry(entry: TimelineEntry): string | null {
  if (entry.kind.kind === 'user_message') return 'user'
  if (entry.kind.kind === 'assistant_message') return `bot:${entry.kind.bot_id}`
  return null
}

function findScrollParent(node: HTMLElement | null): HTMLElement | undefined {
  if (!node) return undefined
  const marked = node.closest<HTMLElement>('[data-slot="chat-scroll-region"]')
  if (marked) return marked
  let cur = node.parentElement
  while (cur) {
    if (cur.className && typeof cur.className === 'string' && cur.className.includes('overflow-y-auto')) {
      return cur
    }
    cur = cur.parentElement
  }
  return undefined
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
  const { t } = useTranslation()
  const listRef = useRef<HTMLDivElement | null>(null)
  const virtuosoRef = useRef<VirtuosoHandle | null>(null)
  const [scrollParent, setScrollParent] = useState<HTMLElement | undefined>(undefined)
  const [isAtBottom, setIsAtBottom] = useState(true)
  const isTestDom = typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent)

  const handleListRef = useCallback((node: HTMLDivElement | null) => {
    listRef.current = node
    setScrollParent(findScrollParent(node))
  }, [])

  const isLiveTurnPersisted = useMemo(
    () =>
      liveTurn != null &&
      entries.some((e) => e.kind.kind === 'assistant_message' && e.kind.turn_id === liveTurn.turn_id),
    [entries, liveTurn],
  )
  const visibleLiveTurn = isLiveTurnPersisted ? undefined : liveTurn

  const hasLiveTurn = Boolean(visibleLiveTurn)
  const liveTurnText = visibleLiveTurn?.text
  const liveTurnReasoning = visibleLiveTurn?.reasoning
  const liveTurnReceiptsLen = visibleLiveTurn?.tool_receipts.length ?? 0

  useEffect(() => {
    if (!hasLiveTurn || !isAtBottom || !scrollParent) return
    scrollParent.scrollTo?.({ top: scrollParent.scrollHeight, behavior: 'smooth' })
  }, [hasLiveTurn, liveTurnText, liveTurnReasoning, liveTurnReceiptsLen, isAtBottom, scrollParent])

  // Jump-to-anchor via Virtuoso scrollToIndex with DOM fallback for highlight sync.
  useEffect(() => {
    if (highlightedSeq == null) return
    const targetIdx = entries.findIndex((e) => e.seq === highlightedSeq)
    if (targetIdx >= 0) {
      virtuosoRef.current?.scrollToIndex({
        index: targetIdx,
        align: 'center',
        behavior: 'smooth',
      })
    }
    const target = listRef.current?.querySelector<HTMLElement>(`[data-entry-seq="${highlightedSeq}"]`)
    target?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
  }, [highlightedSeq, entries])

  const switchoverTurnIds = useMemo(() => {
    const ids = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'switchover_notice') {
        ids.add(entry.kind.trace.turn_id)
      }
    }
    return ids
  }, [entries])

  // Precompute previous user prompt per entry in O(N) so virtualized item rendering stays O(1).
  const retryPrompts = useMemo(() => {
    const out: Array<string | null> = new Array(entries.length).fill(null)
    let lastUserPrompt: string | null = null
    for (let i = 0; i < entries.length; i += 1) {
      const k = entries[i].kind
      if (k.kind === 'user_message' && k.text.trim()) {
        lastUserPrompt = k.text
      } else if (k.kind === 'assistant_message') {
        out[i] = lastUserPrompt
      }
    }
    return out
  }, [entries])

  const computeItemKey = useCallback((_idx: number, entry: TimelineEntry) => {
    return entry.kind.kind === 'switchover_notice'
      ? `sw-${entry.kind.trace.turn_id}-${entry.kind.trace.from_attempt_epoch}-${entry.kind.trace.to_attempt_epoch}`
      : String(entry.seq)
  }, [])

  const renderItem = useCallback(
    (idx: number, entry: TimelineEntry) => {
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
      const switched =
        entry.kind.kind === 'assistant_message' &&
        (switchoverTurnIds.has(entry.kind.turn_id) || entry.kind.attempt_epoch > 1)

      return (
        <ChatMessageItem
          entry={entry}
          sessionId={sessionId}
          isGroupChat={isGroupChat}
          isGroupedContinuation={isGroupedContinuation}
          spacingClass={spacingClass}
          spacingKind={spacingKind}
          retryPrompt={retryPrompts[idx] ?? null}
          liveTurnActive={Boolean(visibleLiveTurn)}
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
    },
    [
      entries,
      switchoverTurnIds,
      retryPrompts,
      sessionId,
      isGroupChat,
      visibleLiveTurn,
      bots,
      resolveBotAvatar,
      backendDisplayName,
      forcedExpandedCalls,
      highlightedCallId,
      highlightedSeq,
      resolvingToolApprovalId,
      onReply,
      onRetry,
      onEditAndRegenerate,
      onForkFromHere,
      onOpenFile,
      onResolveApproval,
    ],
  )

  const handleJumpToBottom = () => {
    if (entries.length === 0) return
    virtuosoRef.current?.scrollToIndex({
      index: entries.length - 1,
      align: 'end',
      behavior: 'smooth',
    })
    setIsAtBottom(true)
  }

  const initialItemCount = Math.min(entries.length, VIRTUAL_INITIAL_ITEM_CAP)
  const hostProvidesScrollPill = Boolean(scrollParent?.matches('[data-slot="chat-scroll-region"]'))

  return (
    <div
      ref={handleListRef}
      className="relative flex w-full flex-col"
      data-slot="chat-message-list"
      data-virtualized="true"
      data-total-items={entries.length}
    >
      {entries.length > 0 && (
        <Virtuoso
          key={isTestDom ? `test-${sessionId ?? ''}-${initialItemCount}` : `virt-${sessionId ?? ''}`}
          ref={virtuosoRef}
          data={entries}
          customScrollParent={scrollParent}
          useWindowScroll={false}
          initialItemCount={initialItemCount}
          computeItemKey={computeItemKey}
          itemContent={renderItem}
          followOutput={(atBottom) => (atBottom ? 'smooth' : false)}
          atBottomStateChange={setIsAtBottom}
          atBottomThreshold={48}
          increaseViewportBy={{ top: 320, bottom: 320 }}
          style={scrollParent ? undefined : { height: '100%', minHeight: 240 }}
        />
      )}

      {visibleLiveTurn && (
        <LiveTurnMessageItem
          liveTurn={visibleLiveTurn}
          sessionId={sessionId}
          isGroupChat={isGroupChat}
          switched={visibleLiveTurn.attempt_epoch > 1 || switchoverTurnIds.has(visibleLiveTurn.turn_id)}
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

      {!hostProvidesScrollPill && !isAtBottom && entries.length > 0 && (
        <div className="pointer-events-none sticky bottom-3 z-10 flex justify-center">
          <button
            type="button"
            data-slot="chat-jump-to-bottom"
            onClick={handleJumpToBottom}
            className="pointer-events-auto inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-full border border-line bg-surface px-3 text-[11.5px] font-medium text-ink shadow-[var(--shadow-card)] transition-colors hover:bg-hover"
          >
            <ArrowDown className="size-3.5 text-ink-2" />
            <span>{t('chat.jumpToBottom')}</span>
          </button>
        </div>
      )}
    </div>
  )
}
