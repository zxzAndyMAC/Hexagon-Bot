// P0-6 + P0-10 + D67 ChatMessageList:
// - Normal-sized sessions (entries.length <= CHAT_VIRTUALIZE_THRESHOLD): pure native flex-col normal flow
//   so horizontal overlap, chronological inversion, error-card occlusion, and estimateSize jitter are impossible.
// - Very long sessions (> CHAT_VIRTUALIZE_THRESHOLD): react-virtuoso with zero external margins (padding-top inside
//   flow-root BFC wrappers) and a stable module-level Footer component + context prop for LiveTurnMessageItem
//   so virtualized items never collapse margins, overflow, invert, or remount during streaming text_delta updates.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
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
import { clearUnclampedForwardHeight, syncScrollBottomOnLayout } from '@/hooks/useStickToBottom'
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

/** Sessions at or below this entry count render in pure normal-flow flex column for exact geometry. */
export const CHAT_VIRTUALIZE_THRESHOLD = 150
const VIRTUAL_INITIAL_ITEM_CAP = 50
const AT_BOTTOM_THRESHOLD_PX = 48

interface VirtuosoListContext {
  visibleLiveTurn: LiveTurnViewModel | undefined
  hasEntries: boolean
  sessionId: SessionId | null
  isGroupChat: boolean
  switched: boolean
  bots: Bot[]
  resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
  backendDisplayName: (backendId: string) => string
  forcedExpandedCalls: Record<string, boolean>
  highlightedCallId: string | null
  resolvingToolApprovalId: string | null
  workspaceRootPath?: string | null
  onOpenFile?: (path: string, line?: number) => void
  onOpenLocalPreviewFile?: (href: string) => void | Promise<void>
  onResolveApproval?: (args: {
    sessionId: SessionId
    approvalId: string
    resolution: ToolApprovalResolution
    requiresHostReceipt: boolean
  }) => Promise<unknown>
}

// Stable module-level Footer component (never inline!) so react-virtuoso updates context in place
// without unmounting/remounting LiveTurnMessageItem on streaming text_delta ticks.
function VirtuosoLiveTurnFooter({ context }: { context?: VirtuosoListContext }) {
  if (!context?.visibleLiveTurn) return null
  return (
    <div className="w-full flow-root" data-slot="live-turn-row">
      <LiveTurnMessageItem
        liveTurn={context.visibleLiveTurn}
        sessionId={context.sessionId}
        isGroupChat={context.isGroupChat}
        switched={context.switched}
        spacingClass={context.hasEntries ? 'pt-6' : ''}
        bots={context.bots}
        resolveBotAvatar={context.resolveBotAvatar}
        backendDisplayName={context.backendDisplayName}
        forcedExpandedCalls={context.forcedExpandedCalls}
        highlightedCallId={context.highlightedCallId}
        resolvingToolApprovalId={context.resolvingToolApprovalId}
        workspaceRootPath={context.workspaceRootPath}
        onOpenFile={context.onOpenFile}
        onOpenLocalPreviewFile={context.onOpenLocalPreviewFile}
        onResolveApproval={context.onResolveApproval}
      />
    </div>
  )
}

const VIRTUOSO_COMPONENTS = {
  Footer: VirtuosoLiveTurnFooter,
}

function speakerKeyForEntry(entry: TimelineEntry): string | null {
  if (entry.kind.kind === 'user_message') return 'user'
  if (entry.kind.kind === 'assistant_message') return `bot:${entry.kind.bot_id}`
  return null
}

function advanceScrollElementToBottom(el: HTMLElement | undefined, followBottom = true): boolean {
  if (!el) return false
  return syncScrollBottomOnLayout(el, followBottom) !== 'noop'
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
  workspaceRootPath,
  onOpenFile,
  onOpenLocalPreviewFile,
  onResolveApproval,
  onContinueTruncatedTurn,
  continuingTruncated = false,
  hostIsAtBottom,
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
  workspaceRootPath?: string | null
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
  hostIsAtBottom?: boolean
}) {
  const { t } = useTranslation()
  const listRef = useRef<HTMLDivElement | null>(null)
  const virtuosoRef = useRef<VirtuosoHandle | null>(null)
  const scrollParentRef = useRef<HTMLElement | undefined>(undefined)
  const isAtBottomRef = useRef(true)
  const userScrolledUpRef = useRef(false)
  const prevScrollTopRef = useRef(0)
  const programmaticClampTopRef = useRef<number | null>(null)
  const hostIsAtBottomRef = useRef<boolean | undefined>(hostIsAtBottom)
  const prevSessionIdRef = useRef<SessionId | null>(sessionId)
  const prevHadLiveTurnRef = useRef(false)
  const clampRafRef = useRef<number | null>(null)
  const [scrollHost, setScrollHost] = useState<{ resolved: boolean; el: HTMLElement | undefined }>({
    resolved: false,
    el: undefined,
  })
  const [isAtBottom, setIsAtBottom] = useState(true)
  const isTestDom = typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent)

  const scrollParent = scrollHost.el
  const isVirtualized = entries.length > CHAT_VIRTUALIZE_THRESHOLD
  const hostProvidesScrollPill = Boolean(scrollParent?.matches('[data-slot="chat-scroll-region"]'))

  const handleListRef = useCallback((node: HTMLDivElement | null) => {
    listRef.current = node
    if (!node) return
    const parent = findScrollParent(node)
    scrollParentRef.current = parent
    setScrollHost((prev) =>
      prev.resolved && prev.el === parent ? prev : { resolved: true, el: parent },
    )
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

  useLayoutEffect(() => {
    hostIsAtBottomRef.current = hostIsAtBottom
  }, [hostIsAtBottom])

  // Standalone scroll containers (e.g. SplitChatPane without ChatView's useStickToBottom) track
  // at-bottom state directly with directional upward-wheel protection and zero smooth-scroll loops.
  useEffect(() => {
    if (!scrollParent || hostProvidesScrollPill) return
    prevScrollTopRef.current = scrollParent.scrollTop
    const syncAtBottom = () => {
      if (programmaticClampTopRef.current !== null) {
        const clampedTop = programmaticClampTopRef.current
        programmaticClampTopRef.current = null
        if (userScrolledUpRef.current && Math.abs(scrollParent.scrollTop - clampedTop) <= 1) {
          prevScrollTopRef.current = scrollParent.scrollTop
          return
        }
      }
      clearUnclampedForwardHeight(scrollParent)
      const distance = scrollParent.scrollHeight - scrollParent.scrollTop - scrollParent.clientHeight
      if (userScrolledUpRef.current) {
        const scrolledDownToBottom =
          scrollParent.scrollTop > prevScrollTopRef.current && distance <= AT_BOTTOM_THRESHOLD_PX
        const notScrollable = scrollParent.scrollHeight <= scrollParent.clientHeight + 1
        const reachedExactBottom =
          notScrollable || (distance <= 2 && scrollParent.scrollTop >= prevScrollTopRef.current)
        if (scrolledDownToBottom || reachedExactBottom) {
          userScrolledUpRef.current = false
          isAtBottomRef.current = true
          setIsAtBottom(true)
        } else {
          isAtBottomRef.current = false
          setIsAtBottom(false)
        }
        prevScrollTopRef.current = scrollParent.scrollTop
        return
      }
      const near = distance <= AT_BOTTOM_THRESHOLD_PX
      isAtBottomRef.current = near
      setIsAtBottom(near)
      prevScrollTopRef.current = scrollParent.scrollTop
    }
    const handleWheel = (e: WheelEvent) => {
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(scrollParent)
      if (e.deltaY < 0 && scrollParent.scrollHeight > scrollParent.clientHeight + 1) {
        prevScrollTopRef.current = scrollParent.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
      }
    }
    const clearProgrammatic = () => {
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(scrollParent)
    }
    syncAtBottom()
    scrollParent.addEventListener('scroll', syncAtBottom, { passive: true })
    scrollParent.addEventListener('wheel', handleWheel, { passive: true })
    scrollParent.addEventListener('pointerdown', clearProgrammatic, { passive: true })
    scrollParent.addEventListener('touchstart', clearProgrammatic, { passive: true })
    scrollParent.addEventListener('keydown', clearProgrammatic, { passive: true })
    return () => {
      scrollParent.removeEventListener('scroll', syncAtBottom)
      scrollParent.removeEventListener('wheel', handleWheel)
      scrollParent.removeEventListener('pointerdown', clearProgrammatic)
      scrollParent.removeEventListener('touchstart', clearProgrammatic)
      scrollParent.removeEventListener('keydown', clearProgrammatic)
    }
  }, [scrollParent, hostProvidesScrollPill])

  useEffect(
    () => () => {
      if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(clampRafRef.current)
        clampRafRef.current = null
      }
    },
    [],
  )

  useLayoutEffect(() => {
    const sessionChanged = !Object.is(prevSessionIdRef.current, sessionId)
    prevSessionIdRef.current = sessionId
    const prevHadLiveTurn = prevHadLiveTurnRef.current
    prevHadLiveTurnRef.current = hasLiveTurn
    if (sessionChanged) {
      programmaticClampTopRef.current = null
      userScrolledUpRef.current = false
      isAtBottomRef.current = true
      setIsAtBottom(true)
    }

    const scroller = scrollParentRef.current
    const liveTurnCollapsed = prevHadLiveTurn && !hasLiveTurn
    if (isVirtualized && liveTurnCollapsed) {
      // B1 (INV-V38-D10 Rule 3): When ChatView owns scrolling, derive follow strictly from
      // authoritative `hostIsAtBottom` (never from unmaintained local refs).
      const follow = hostProvidesScrollPill
        ? hostIsAtBottom === true
        : isAtBottomRef.current && !userScrolledUpRef.current
      if (follow && entries.length > 0) {
        virtuosoRef.current?.scrollToIndex({
          index: entries.length - 1,
          align: 'end',
          behavior: 'auto',
        })
      }
      if (scroller) {
        const outcome = syncScrollBottomOnLayout(scroller, follow)
        if (outcome === 'clamped') {
          if (!hostProvidesScrollPill && userScrolledUpRef.current) {
            programmaticClampTopRef.current = scroller.scrollTop
          }
          if (typeof requestAnimationFrame === 'function') {
            if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
              cancelAnimationFrame(clampRafRef.current)
            }
            clampRafRef.current = requestAnimationFrame(() => {
              clampRafRef.current = null
              const cur = scrollParentRef.current
              if (!cur) return
              clearUnclampedForwardHeight(cur)
              const rafFollow = hostProvidesScrollPill
                ? hostIsAtBottomRef.current === true
                : isAtBottomRef.current && !userScrolledUpRef.current
              const rafOutcome = syncScrollBottomOnLayout(cur, rafFollow)
              if (rafOutcome === 'clamped' && !hostProvidesScrollPill && userScrolledUpRef.current) {
                programmaticClampTopRef.current = cur.scrollTop
              }
            })
          }
        }
        if (outcome !== 'noop') prevScrollTopRef.current = scroller.scrollTop
      }
      return
    }

    if (hostProvidesScrollPill) return
    if (!scroller) return
    const follow = isAtBottomRef.current && !userScrolledUpRef.current
    const outcome = syncScrollBottomOnLayout(scroller, follow)
    if (outcome === 'clamped') {
      if (userScrolledUpRef.current) programmaticClampTopRef.current = scroller.scrollTop
      if (typeof requestAnimationFrame === 'function') {
        if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
          cancelAnimationFrame(clampRafRef.current)
        }
        clampRafRef.current = requestAnimationFrame(() => {
          clampRafRef.current = null
          const cur = scrollParentRef.current
          if (!cur) return
          clearUnclampedForwardHeight(cur)
          const rafOutcome = syncScrollBottomOnLayout(cur, isAtBottomRef.current && !userScrolledUpRef.current)
          if (rafOutcome === 'clamped' && userScrolledUpRef.current) {
            programmaticClampTopRef.current = cur.scrollTop
          }
          if (rafOutcome !== 'noop') prevScrollTopRef.current = cur.scrollTop
        })
      }
    }
    if (outcome !== 'noop') {
      prevScrollTopRef.current = scroller.scrollTop
    }
  }, [
    sessionId,
    hostProvidesScrollPill,
    hostIsAtBottom,
    scrollParent,
    isVirtualized,
    entries.length,
    hasLiveTurn,
    liveTurnText,
    liveTurnReasoning,
    liveTurnReceiptsLen,
  ])

  // Jump-to-anchor via Virtuoso scrollToIndex (when virtualized) with DOM fallback for normal flow.
  useEffect(() => {
    if (highlightedSeq == null) return
    if (isVirtualized) {
      const targetIdx = entries.findIndex((e) => e.seq === highlightedSeq)
      if (targetIdx >= 0) {
        virtuosoRef.current?.scrollToIndex({
          index: targetIdx,
          align: 'center',
          behavior: 'auto',
        })
        return
      }
    }
    const target = listRef.current?.querySelector<HTMLElement>(`[data-entry-seq="${highlightedSeq}"]`)
    target?.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
  }, [highlightedSeq, entries, isVirtualized])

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
      // Padding-based spacing inside a flow-root BFC guarantees zero margin collapse so
      // Virtuoso's measured offsetHeight matches the true rendered row box to the pixel.
      const rowPaddingClass = idx === 0 ? '' : isSameSpeaker ? 'pt-1.5' : 'pt-6'
      const switched =
        entry.kind.kind === 'assistant_message' &&
        (switchoverTurnIds.has(entry.kind.turn_id) || entry.kind.attempt_epoch > 1)

      return (
        <div className={`w-full flow-root ${rowPaddingClass}`}>
          <ChatMessageItem
            entry={entry}
            sessionId={sessionId}
            isGroupChat={isGroupChat}
            isGroupedContinuation={isGroupedContinuation}
            spacingClass=""
            spacingKind={spacingKind}
            retryPrompt={retryPrompts[idx] ?? null}
            liveTurnActive={hasLiveTurn}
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
            workspaceRootPath={workspaceRootPath}
            onOpenFile={onOpenFile}
            onOpenLocalPreviewFile={onOpenLocalPreviewFile}
            onResolveApproval={onResolveApproval}
            onContinueTruncatedTurn={onContinueTruncatedTurn}
            continuingTruncated={continuingTruncated}
          />
        </div>
      )
    },
    [
      entries,
      switchoverTurnIds,
      retryPrompts,
      sessionId,
      isGroupChat,
      hasLiveTurn,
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
      workspaceRootPath,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
      onContinueTruncatedTurn,
      continuingTruncated,
    ],
  )

  const liveTurnSwitched = Boolean(
    visibleLiveTurn &&
      (visibleLiveTurn.attempt_epoch > 1 || switchoverTurnIds.has(visibleLiveTurn.turn_id)),
  )

  const virtuosoContext = useMemo<VirtuosoListContext>(
    () => ({
      visibleLiveTurn,
      hasEntries: entries.length > 0,
      sessionId,
      isGroupChat,
      switched: liveTurnSwitched,
      bots,
      resolveBotAvatar,
      backendDisplayName,
      forcedExpandedCalls,
      highlightedCallId,
      resolvingToolApprovalId,
      workspaceRootPath,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
    }),
    [
      visibleLiveTurn,
      entries.length,
      sessionId,
      isGroupChat,
      liveTurnSwitched,
      bots,
      resolveBotAvatar,
      backendDisplayName,
      forcedExpandedCalls,
      highlightedCallId,
      resolvingToolApprovalId,
      workspaceRootPath,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
    ],
  )

  const handleVirtuosoAtBottomChange = useCallback(
    (atBottom: boolean) => {
      if (hostProvidesScrollPill) return
      if (userScrolledUpRef.current && atBottom) return
      isAtBottomRef.current = atBottom
      setIsAtBottom(atBottom)
    },
    [hostProvidesScrollPill],
  )

  const handleJumpToBottom = () => {
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    if (isVirtualized && entries.length > 0) {
      virtuosoRef.current?.scrollToIndex({
        index: entries.length - 1,
        align: 'end',
        behavior: 'auto',
      })
    }
    advanceScrollElementToBottom(scrollParentRef.current)
    if (scrollParentRef.current) {
      prevScrollTopRef.current = scrollParentRef.current.scrollTop
    }
  }

  const initialItemCount = Math.min(entries.length, VIRTUAL_INITIAL_ITEM_CAP)

  return (
    <div
      ref={handleListRef}
      className="relative flex w-full flex-col [overflow-anchor:none]"
      style={{ overflowAnchor: 'none' }}
      data-slot="chat-message-list"
      data-virtualized={isVirtualized ? 'true' : 'false'}
      data-total-items={entries.length}
    >
      {isVirtualized ? (
        scrollHost.resolved && (
          <Virtuoso
            key={isTestDom ? `test-${sessionId ?? ''}-${initialItemCount}` : `virt-${sessionId ?? ''}`}
            ref={virtuosoRef}
            data={entries}
            context={virtuosoContext}
            components={VIRTUOSO_COMPONENTS}
            customScrollParent={scrollParent}
            useWindowScroll={false}
            initialItemCount={initialItemCount}
            computeItemKey={computeItemKey}
            itemContent={renderItem}
            followOutput={false}
            atBottomStateChange={handleVirtuosoAtBottomChange}
            atBottomThreshold={AT_BOTTOM_THRESHOLD_PX}
            increaseViewportBy={{ top: 320, bottom: 320 }}
            style={scrollParent ? undefined : { height: '100%', minHeight: 240 }}
          />
        )
      ) : (
        <>
          {entries.map((entry, idx) => (
            <div key={computeItemKey(idx, entry)} className="w-full">
              {renderItem(idx, entry)}
            </div>
          ))}
          {visibleLiveTurn && (
            <div className="w-full flow-root" data-slot="live-turn-row">
              <LiveTurnMessageItem
                liveTurn={visibleLiveTurn}
                sessionId={sessionId}
                isGroupChat={isGroupChat}
                switched={liveTurnSwitched}
                spacingClass={entries.length > 0 ? 'pt-6' : ''}
                bots={bots}
                resolveBotAvatar={resolveBotAvatar}
                backendDisplayName={backendDisplayName}
                forcedExpandedCalls={forcedExpandedCalls}
                highlightedCallId={highlightedCallId}
                resolvingToolApprovalId={resolvingToolApprovalId}
                workspaceRootPath={workspaceRootPath}
                onOpenFile={onOpenFile}
                onOpenLocalPreviewFile={onOpenLocalPreviewFile}
                onResolveApproval={onResolveApproval}
              />
            </div>
          )}
        </>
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
