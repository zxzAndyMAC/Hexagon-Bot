// P0-6 + P0-10 + D67 ChatMessageList:
// - Normal-sized sessions (entries.length <= CHAT_VIRTUALIZE_THRESHOLD): pure native flex-col normal flow
//   so horizontal overlap, chronological inversion, error-card occlusion, and estimateSize jitter are impossible.
// - Very long sessions (> CHAT_VIRTUALIZE_THRESHOLD): react-virtuoso with zero external margins (padding-top inside
//   flow-root BFC wrappers) and a stable module-level Footer component + context prop for LiveTurnMessageItem
//   so virtualized items never collapse margins, overflow, invert, or remount during streaming text_delta updates.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowDown, ChevronDown, ChevronRight } from 'lucide-react'
import { Virtuoso, type VirtuosoHandle } from 'react-virtuoso'
import type {
  Bot,
  BotId,
  SessionId,
  SessionPermissionMode,
  TimelineEntry,
  ToolApprovalResolution,
  ToolReceiptSummary,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import type { EntryFullTextHydrationError } from '@/stores/sessionSnapshotLoader'
import { hasPersistedLiveTurnFinalEntry } from '@/lib/timelineEntryFlags'
import { isEntryFullTextPending } from '@/stores/sessionSnapshotLoader'
import type { CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import {
  captureNonVirtualizedTopSeq,
  captureVirtualizedTopAnchor,
  clearUnclampedForwardHeight,
  getSessionScrollAnchor,
  hasRealVirtualizedItemGeometry,
  recordProgrammaticAnchorScrollTop,
  recordSessionScrollAnchor,
  syncScrollBottomOnLayout,
  type SessionScrollAnchor,
  type StickToBottomResult,
} from '@/hooks/useStickToBottom'
import {
  captureLiveSettleBlockAnchor,
  captureViewportBlockAnchor,
  restoreLiveSettleBlockAnchor,
  type LiveSettleBlockAnchor,
} from '@/lib/liveSettleScrollAnchor'
import {
  hasModifiedWorkspaceFailure,
  isStructuredSystemNoticeError,
} from '@/lib/formatProtocolError'
import { useAppStore } from '@/store'
import { selectSessionContextEpochBucket, type ContextEpochPendingTransition } from '@/stores/sessionEpochSlice'
import { ChatMessageItem, LiveTurnMessageItem } from './ChatMessageItem'
import { ContextEpochTransitionRow } from './ContextEpochDivider'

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
  status?: 'streaming' | 'completed' | 'failed' | 'cancelled'
}

/** Sessions above this entry count or (>= min rows && total char budget) enable anchored Virtuoso virtualization. */
export const CHAT_VIRTUALIZE_THRESHOLD = 24
export const CHAT_VIRTUALIZE_CHAR_THRESHOLD = 16_000
export const CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET = 8
const VIRTUAL_INITIAL_ITEM_CAP = 24
const AT_BOTTOM_THRESHOLD_PX = 48
const VIRTUOSO_RESTORE_MAX_ATTEMPTS = 6
const VIRTUOSO_RESTORE_TIMEOUT_MS = 1500
const VIRTUOSO_BLANK_CIRCUIT_TIMEOUT_MS = 250

type VirtuosoRestoreMode = 'none' | 'anchor' | 'bottom'

interface VirtuosoListContext {
  visibleLiveTurn: LiveTurnViewModel | undefined
  pendingTransition: ContextEpochPendingTransition | null
  onCancelTransition?: () => void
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
}

// Stable module-level Footer component (never inline!) so react-virtuoso updates context in place
// without unmounting/remounting LiveTurnMessageItem on streaming text_delta ticks.
function VirtuosoLiveTurnFooter({ context }: { context?: VirtuosoListContext }) {
  if (!context?.visibleLiveTurn && !context?.pendingTransition) return null
  return (
    <>
      {context.pendingTransition && context.onCancelTransition && (
        <ContextEpochTransitionRow
          transition={context.pendingTransition}
          onCancel={context.onCancelTransition}
        />
      )}
      {context.visibleLiveTurn && (
        <div className="min-w-0 w-full flow-root" data-slot="live-turn-row">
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
            workspaceScopeId={context.workspaceScopeId}
            effectivePermissionMode={context.effectivePermissionMode}
            workspaceBound={context.workspaceBound}
            onOpenFile={context.onOpenFile}
            onOpenLocalPreviewFile={context.onOpenLocalPreviewFile}
            onResolveApproval={context.onResolveApproval}
          />
        </div>
      )}
    </>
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

function getAnchoredItemDriftPx(
  scroller: HTMLElement,
  targetIdx: number,
  targetOffsetPx: number,
): number | null {
  const itemEl = scroller.querySelector<HTMLElement>(`[data-index="${targetIdx}"]`)
  if (!itemEl) return null
  const scrollerRect = scroller.getBoundingClientRect()
  if (scrollerRect.height <= 0) return null
  const itemRect = itemEl.getBoundingClientRect()
  if (itemRect.height <= 0 && itemRect.top === 0 && itemRect.bottom === 0) return null
  return itemRect.top - scrollerRect.top - targetOffsetPx
}

function isVirtuosoScrollerAtBottom(
  scroller: HTMLElement | undefined,
  lastRange: { startIndex: number; endIndex: number } | null,
  rowCount: number,
): boolean {
  if (rowCount <= 0) return true
  if (!lastRange || lastRange.endIndex < rowCount - 2) return false
  if (!scroller) return true
  if (scroller.scrollHeight > scroller.clientHeight) {
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= AT_BOTTOM_THRESHOLD_PX
  }
  if (scroller.clientHeight > 0) {
    return scroller.querySelector('[data-index]') !== null
  }
  return true
}

function resolveRestoreTargetIdx(
  savedAnchor: SessionScrollAnchor | null,
  rows: ReadonlyArray<{ entry: TimelineEntry }>,
): number | null {
  if (!savedAnchor || savedAnchor.isAtBottom || rows.length === 0) return null
  if (savedAnchor.topSeq != null) {
    const seqIdx = rows.findIndex((r) => r.entry.seq === savedAnchor.topSeq)
    if (seqIdx >= 0) return seqIdx
  }
  if (savedAnchor.topIndex != null) {
    return Math.max(0, Math.min(rows.length - 1, savedAnchor.topIndex))
  }
  return null
}

export function ChatMessageList({
  entries,
  liveTurn,
  sessionRunning = false,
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
  workspaceScopeId,
  effectivePermissionMode,
  workspaceBound,
  hydrationErrorsBySeq,
  onRetryFullTextHydration,
  onOpenFile,
  onOpenLocalPreviewFile,
  onResolveApproval,
  onContinueTruncatedTurn,
  continuingTruncated = false,
  hostIsAtBottom,
  onProgrammaticJumpStart,
  onJumpSettled,
  onSyncSettledAnchor,
}: {
  entries: TimelineEntry[]
  liveTurn?: LiveTurnViewModel
  sessionRunning?: boolean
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
  workspaceScopeId?: WorkspaceScopeId | null
  effectivePermissionMode?: SessionPermissionMode | null
  workspaceBound?: boolean
  hydrationErrorsBySeq?: Readonly<Record<number, EntryFullTextHydrationError>>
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
  hostIsAtBottom?: boolean
  onProgrammaticJumpStart?: () => void
  onJumpSettled?: (sessionId: SessionId, seq: number) => void
  onSyncSettledAnchor?: StickToBottomResult['syncSettledAnchor']
}) {
  const { t } = useTranslation()
  const contextEpochBucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const toggleContextEpochSegmentExpanded = useAppStore((s) => s.toggleContextEpochSegmentExpanded)
  const expandContextEpochForSeq = useAppStore((s) => s.expandContextEpochForSeq)
  const cancelPendingContextEpochTransition = useAppStore((s) => s.cancelPendingContextEpochTransition)
  const [initialAnchor] = useState<SessionScrollAnchor | null>(() => getSessionScrollAnchor(sessionId))
  const initialScrolledUp = Boolean(initialAnchor && !initialAnchor.isAtBottom)
  const listRef = useRef<HTMLDivElement | null>(null)
  const virtuosoRef = useRef<VirtuosoHandle | null>(null)
  const scrollParentRef = useRef<HTMLElement | undefined>(undefined)
  const foldAnchorRef = useRef<{ rotationId: string; prevTop: number } | null>(null)
  const isAtBottomRef = useRef(!initialScrolledUp)
  const userScrolledUpRef = useRef(initialScrolledUp)
  const prevScrollTopRef = useRef(initialAnchor?.scrollTop ?? 0)
  const programmaticClampTopRef = useRef<number | null>(null)
  const hostIsAtBottomRef = useRef<boolean | undefined>(hostIsAtBottom)
  const prevSessionIdRef = useRef<SessionId | null>(sessionId)
  const currentSessionIdRef = useRef<SessionId | null>(sessionId)
  const prevVisibleCountRef = useRef<number>(0)
  const visibleRowCountRef = useRef<number>(0)
  const positionedStateRef = useRef<{ sessionId: SessionId | null; virtualized: boolean } | null>(null)
  const restoreModeRef = useRef<VirtuosoRestoreMode>('none')
  const restoringSessionRef = useRef<SessionId | null>(null)
  const restoreTargetIdxRef = useRef<number | null>(null)
  const restoreTargetOffsetPxRef = useRef<number>(0)
  const restoreFallbackScrollTopRef = useRef<number | null>(null)
  const restoreAttemptsRef = useRef<number>(0)
  const lastVirtuosoRangeRef = useRef<{ startIndex: number; endIndex: number } | null>(null)
  const restoreTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const restoreRafRef = useRef<number | null>(null)
  const restoreConfirmRafRef = useRef<number | null>(null)
  const rangeCaptureRafRef = useRef<number | null>(null)
  const prevHadLiveTurnRef = useRef(false)
  const clampRafRef = useRef<number | null>(null)
  const [scrollHost, setScrollHost] = useState<{ resolved: boolean; el: HTMLElement | undefined }>({
    resolved: false,
    el: undefined,
  })
  const [isAtBottom, setIsAtBottom] = useState(() => !initialScrolledUp)
  const [syncedHighlightedSeq, setSyncedHighlightedSeq] = useState<number | null>(highlightedSeq)
  if (!Object.is(syncedHighlightedSeq, highlightedSeq)) {
    setSyncedHighlightedSeq(highlightedSeq)
    if (highlightedSeq != null && sessionId) {
      setIsAtBottom(false)
    }
  }
  const [archivedExpanded, setArchivedExpanded] = useState(false)
  const [blankFallbackSessions, setBlankFallbackSessions] = useState<Record<string, boolean>>({})
  const isTestDom = typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent)

  const { expandedRotationIds, contextEpochs, pendingTransition } = contextEpochBucket
  const archivedEpochNos = useMemo(() => {
    const byNo = new Map<number, boolean[]>()
    for (const item of contextEpochs) {
      if (item.status === 'reverted') continue
      const arr = byNo.get(item.epoch_no) ?? []
      arr.push(Boolean(item.archived_in_ui))
      byNo.set(item.epoch_no, arr)
    }
    const out = new Set<number>()
    for (const [no, flags] of byNo) {
      if (flags.length > 0 && flags.every(Boolean)) out.add(no)
    }
    return out
  }, [contextEpochs])

  const highlightedInArchived = useMemo(() => {
    if (highlightedSeq == null || archivedEpochNos.size === 0) return false
    let prevStart = 0
    let prevSegNo = 1
    for (let i = 0; i < entries.length; i += 1) {
      const k = entries[i].kind
      if (k.kind === 'context_epoch_divider' && k.undo_state !== 'reverted' && k.epoch_no >= 2) {
        if (archivedEpochNos.has(prevSegNo)) {
          for (let j = prevStart; j <= i; j += 1) {
            if (entries[j].seq === highlightedSeq) return true
          }
        }
        prevStart = i + 1
        prevSegNo = k.epoch_no
      }
    }
    return false
  }, [highlightedSeq, archivedEpochNos, entries])

  const [prevHighlightForArchive, setPrevHighlightForArchive] = useState<number | null>(null)
  if ((highlightedSeq ?? null) !== prevHighlightForArchive) {
    setPrevHighlightForArchive(highlightedSeq ?? null)
    if (highlightedInArchived && !archivedExpanded) setArchivedExpanded(true)
  }
  const effectiveArchivedExpanded = archivedExpanded || highlightedInArchived

  // Pure non-mutating gentle folding of sealed & archived segments when epoch_no >= 2 (normal flow + Virtuoso).
  const visibleRows = useMemo(() => {
    const activeDividers: Array<{ idx: number; rotationId: string; epochNo: number }> = []
    for (let i = 0; i < entries.length; i += 1) {
      const k = entries[i].kind
      if (k.kind === 'context_epoch_divider' && k.undo_state !== 'reverted' && k.epoch_no >= 2) {
        activeDividers.push({ idx: i, rotationId: k.rotation_id, epochNo: k.epoch_no })
      }
    }
    if (activeDividers.length === 0 && archivedEpochNos.size === 0) {
      return entries.map((entry, origIdx) => ({
        entry, origIdx, prevSegmentCount: 0, prevSegmentLastSeq: null as number | null, isPrevExpanded: false, regionId: undefined as string | undefined,
      }))
    }
    const hiddenIdx = new Set<number>()
    const regionStartByIdx = new Map<number, string>()
    const dividerMeta = new Map<number, { prevCount: number; prevLastSeq: number | null; isExpanded: boolean }>()
    let prevStart = 0
    for (let dIdx = 0; dIdx < activeDividers.length; dIdx += 1) {
      const div = activeDividers[dIdx]
      const prevSegNo = dIdx === 0 ? 1 : activeDividers[dIdx - 1].epochNo
      const prevArchived = archivedEpochNos.has(prevSegNo) && !effectiveArchivedExpanded
      const expanded = !prevArchived && Boolean(expandedRotationIds[div.rotationId])
      let msgCount = 0
      let lastSeq: number | null = null
      let firstVisibleInSeg: number | null = null
      for (let j = prevStart; j < div.idx; j += 1) {
        const kind = entries[j].kind.kind
        if (kind === 'user_message' || kind === 'assistant_message') {
          msgCount += 1
          lastSeq = entries[j].seq
        }
        if (!expanded) hiddenIdx.add(j)
        else if (firstVisibleInSeg === null) firstVisibleInSeg = j
      }
      if (expanded && firstVisibleInSeg !== null) regionStartByIdx.set(firstVisibleInSeg, `segment-region-${div.rotationId}`)
      if (prevArchived) hiddenIdx.add(div.idx)
      dividerMeta.set(div.idx, { prevCount: msgCount, prevLastSeq: lastSeq, isExpanded: expanded })
      prevStart = div.idx + 1
    }
    const out: Array<{ entry: TimelineEntry; origIdx: number; prevSegmentCount: number; prevSegmentLastSeq: number | null; isPrevExpanded: boolean; regionId: string | undefined }> = []
    for (let i = 0; i < entries.length; i += 1) {
      if (hiddenIdx.has(i)) continue
      const meta = dividerMeta.get(i)
      out.push({
        entry: entries[i], origIdx: i, prevSegmentCount: meta?.prevCount ?? 0,
        prevSegmentLastSeq: meta?.prevLastSeq ?? null, isPrevExpanded: meta?.isExpanded ?? false,
        regionId: regionStartByIdx.get(i),
      })
    }
    return out
  }, [entries, expandedRotationIds, archivedEpochNos, effectiveArchivedExpanded])

  const totalEntryChars = useMemo(() => {
    let chars = 0
    for (let i = 0; i < entries.length; i += 1) {
      const k = entries[i].kind
      if (k.kind === 'user_message' || k.kind === 'assistant_message') {
        chars += k.text.length
        if (chars > CHAT_VIRTUALIZE_CHAR_THRESHOLD) return chars
      }
    }
    return chars
  }, [entries])

  const scrollParent = scrollHost.el
  const sessionFallbackKey = sessionId ?? '__none__'
  const wantsVirtualized =
    entries.length > CHAT_VIRTUALIZE_THRESHOLD ||
    (entries.length >= CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET &&
      totalEntryChars > CHAT_VIRTUALIZE_CHAR_THRESHOLD)
  const isVirtualized = wantsVirtualized && !blankFallbackSessions[sessionFallbackKey]
  const hostProvidesScrollPill = Boolean(scrollParent?.matches('[data-slot="chat-scroll-region"]'))

  // V413 (§4 / INV-V412-SEC4-07): 2-rAF / 250ms blank-list self-healing circuit breaker.
  // If Virtuoso renders 0 `[data-index]` children while visibleRows > 0, reset scrollTop = 0 first;
  // if still 0 after 1 more frame / 250ms, fall back this session to normal-flow flex.
  useEffect(() => {
    if (!isVirtualized || !scrollHost.resolved || visibleRows.length === 0) return
    let cancelled = false
    let stage1Ran = false
    let stage2Ran = false
    let raf1: number | null = null
    let raf2: number | null = null
    let raf3: number | null = null
    let timer1: ReturnType<typeof setTimeout> | null = null
    let timer2: ReturnType<typeof setTimeout> | null = null

    const hasRenderedVirtuosoItems = () => {
      const root = listRef.current
      if (!root) return true
      const itemList = root.querySelector('[data-testid="virtuoso-item-list"]')
      if (!itemList) return false
      return itemList.querySelector('[data-index]') !== null
    }

    const clearHandles = () => {
      if (raf1 !== null && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(raf1)
      if (raf2 !== null && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(raf2)
      if (raf3 !== null && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(raf3)
      if (timer1 !== null) clearTimeout(timer1)
      if (timer2 !== null) clearTimeout(timer2)
      raf1 = null
      raf2 = null
      raf3 = null
      timer1 = null
      timer2 = null
    }

    const runStage2 = () => {
      if (cancelled || stage2Ran) return
      stage2Ran = true
      clearHandles()
      if (hasRenderedVirtuosoItems()) return
      setBlankFallbackSessions((prev) =>
        prev[sessionFallbackKey] ? prev : { ...prev, [sessionFallbackKey]: true },
      )
    }

    const runStage1 = () => {
      if (cancelled || stage1Ran) return
      stage1Ran = true
      if (raf1 !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(raf1)
        raf1 = null
      }
      if (raf2 !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(raf2)
        raf2 = null
      }
      if (timer1 !== null) {
        clearTimeout(timer1)
        timer1 = null
      }
      if (hasRenderedVirtuosoItems()) return
      const scroller = scrollParentRef.current
      if (scroller) {
        scroller.scrollTop = 0
        prevScrollTopRef.current = 0
        try {
          scroller.dispatchEvent(new Event('scroll'))
        } catch {
          // Ignore synthetic scroll dispatch failures in headless DOMs.
        }
      }
      timer2 = setTimeout(() => {
        timer2 = null
        if (cancelled || stage2Ran) return
        if (typeof requestAnimationFrame === 'function') {
          raf3 = requestAnimationFrame(() => {
            raf3 = null
            runStage2()
          })
        } else {
          runStage2()
        }
      }, VIRTUOSO_BLANK_CIRCUIT_TIMEOUT_MS)
    }

    // Wait 250ms + 2 rAFs before Stage 1 so slow ResizeObserver/layout cycles never false-trigger.
    timer1 = setTimeout(() => {
      timer1 = null
      if (cancelled || stage1Ran) return
      if (typeof requestAnimationFrame === 'function') {
        raf1 = requestAnimationFrame(() => {
          raf1 = null
          if (cancelled || stage1Ran) return
          raf2 = requestAnimationFrame(() => {
            raf2 = null
            runStage1()
          })
        })
      } else {
        runStage1()
      }
    }, VIRTUOSO_BLANK_CIRCUIT_TIMEOUT_MS)

    return () => {
      cancelled = true
      clearHandles()
    }
  }, [isVirtualized, scrollHost.resolved, sessionFallbackKey, visibleRows.length])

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
    () => hasPersistedLiveTurnFinalEntry(entries, liveTurn),
    [entries, liveTurn],
  )
  const visibleLiveTurn = isLiveTurnPersisted ? undefined : liveTurn

  const hasLiveTurn = Boolean(visibleLiveTurn)
  const liveTurnId = visibleLiveTurn?.turn_id ?? null
  const liveTurnText = visibleLiveTurn?.text
  const liveTurnReasoning = visibleLiveTurn?.reasoning
  const liveTurnReceiptsLen = visibleLiveTurn?.tool_receipts.length ?? 0
  const liveSettleAnchorRef = useRef<LiveSettleBlockAnchor | null>(null)
  const prevLiveTurnStateRef = useRef<{ hadLive: boolean; turnId: string | null }>({
    hadLive: false,
    turnId: null,
  })
  const wheelDetachGuardRef = useRef<number>(0)

  useLayoutEffect(() => {
    hostIsAtBottomRef.current = hostIsAtBottom
    currentSessionIdRef.current = sessionId
  }, [hostIsAtBottom, sessionId])

  // V413 §4 (INV-V413-SEC4-02): Track live first-visible block while detached and restore
  // synchronously on live->persisted settle so viewport never shifts across height deltas.
  useEffect(() => {
    if (!scrollParent || !hasLiveTurn || !liveTurnId) return
    const captureOnScroll = () => {
      const follow = hostProvidesScrollPill
        ? Boolean(hostIsAtBottomRef.current)
        : isAtBottomRef.current && !userScrolledUpRef.current
      if (follow) {
        liveSettleAnchorRef.current = null
        return
      }
      const captured = captureLiveSettleBlockAnchor(scrollParent, liveTurnId)
      if (captured) liveSettleAnchorRef.current = captured
    }
    scrollParent.addEventListener('scroll', captureOnScroll, { passive: true })
    return () => {
      scrollParent.removeEventListener('scroll', captureOnScroll)
    }
  }, [scrollParent, hasLiveTurn, liveTurnId, hostProvidesScrollPill])

  useLayoutEffect(() => {
    const scroller = scrollParentRef.current
    const follow = hostProvidesScrollPill
      ? Boolean(hostIsAtBottomRef.current)
      : isAtBottomRef.current && !userScrolledUpRef.current
    const prev = prevLiveTurnStateRef.current
    if (prev.hadLive && !hasLiveTurn && !follow) {
      const restoredTop = restoreLiveSettleBlockAnchor(scroller, liveSettleAnchorRef.current)
      if (restoredTop !== null && scroller) {
        recordProgrammaticAnchorScrollTop(scroller, restoredTop)
      }
      if (scroller) {
        prevScrollTopRef.current = scroller.scrollTop
        const virtAnchor = hasRealVirtualizedItemGeometry(scroller)
          ? captureVirtualizedTopAnchor(scroller)
          : null
        const settledSeq = virtAnchor ? null : captureNonVirtualizedTopSeq(scroller)
        const settledBlock = virtAnchor ? null : captureViewportBlockAnchor(scroller)
        const settledPatch = virtAnchor
          ? {
              scrollTop: scroller.scrollTop,
              isAtBottom: false,
              topIndex: virtAnchor.topIndex,
              topSeq: virtAnchor.topSeq,
              topSeqOffsetPx: virtAnchor.topSeqOffsetPx,
              blockAnchor: null,
            }
          : {
              scrollTop: scroller.scrollTop,
              isAtBottom: false,
              topIndex: null,
              topSeq: settledSeq?.topSeq ?? null,
              topSeqOffsetPx: settledSeq?.topSeqOffsetPx ?? null,
              blockAnchor: settledBlock,
            }
        if (onSyncSettledAnchor) {
          onSyncSettledAnchor(settledPatch)
        } else if (sessionId) {
          recordSessionScrollAnchor(sessionId, settledPatch)
        }
      }
      liveSettleAnchorRef.current = null
    } else if (hasLiveTurn && liveTurnId && !follow) {
      const captured = captureLiveSettleBlockAnchor(scroller, liveTurnId)
      if (captured) liveSettleAnchorRef.current = captured
    } else if (!hasLiveTurn || follow) {
      liveSettleAnchorRef.current = null
    }
    prevLiveTurnStateRef.current = { hadLive: hasLiveTurn, turnId: liveTurnId }
  }, [
    hasLiveTurn,
    liveTurnId,
    liveTurnText,
    liveTurnReasoning,
    liveTurnReceiptsLen,
    entries.length,
    hostProvidesScrollPill,
    hostIsAtBottom,
    isAtBottom,
    onSyncSettledAnchor,
    sessionId,
  ])

  // Standalone scroll containers (e.g. SplitChatPane without ChatView's useStickToBottom) track
  // at-bottom state directly with directional upward-wheel protection and zero smooth-scroll loops.
  useEffect(() => {
    if (!scrollParent || hostProvidesScrollPill) return
    prevScrollTopRef.current = scrollParent.scrollTop
    const recordStandaloneAnchor = (atBottom: boolean) => {
      const sid = currentSessionIdRef.current
      if (!sid || restoreModeRef.current !== 'none') return
      if (atBottom) {
        recordSessionScrollAnchor(sid, {
          scrollTop: scrollParent.scrollTop,
          isAtBottom: true,
          topIndex: null,
          topSeq: null,
          topSeqOffsetPx: null,
          blockAnchor: null,
          hasNewContent: false,
        })
        return
      }
      if (hasRealVirtualizedItemGeometry(scrollParent)) {
        const captured = captureVirtualizedTopAnchor(scrollParent)
        if (captured) {
          recordSessionScrollAnchor(sid, {
            scrollTop: scrollParent.scrollTop,
            isAtBottom: false,
            topIndex: captured.topIndex,
            topSeq: captured.topSeq,
            topSeqOffsetPx: captured.topSeqOffsetPx,
          })
          return
        }
      }
      const capturedSeq = captureNonVirtualizedTopSeq(scrollParent)
      const capturedBlock = captureViewportBlockAnchor(scrollParent)
      recordSessionScrollAnchor(sid, {
        scrollTop: scrollParent.scrollTop,
        isAtBottom: false,
        topIndex: null,
        topSeq: capturedSeq.topSeq,
        topSeqOffsetPx: capturedSeq.topSeqOffsetPx,
        blockAnchor: capturedBlock,
      })
    }
    const syncAtBottom = () => {
      if (restoreModeRef.current === 'anchor') return
      if (visibleRowCountRef.current === 0 && userScrolledUpRef.current) return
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
      const containerVirtualized = Boolean(scrollParent.querySelector('[data-virtualized="true"]'))
      if (userScrolledUpRef.current) {
        const inWheelDetachGuard = Date.now() < wheelDetachGuardRef.current
        const movedDown = scrollParent.scrollTop > prevScrollTopRef.current + 1
        const scrolledDownToBottom = movedDown && distance <= AT_BOTTOM_THRESHOLD_PX
        const notScrollable =
          !inWheelDetachGuard &&
          !containerVirtualized &&
          visibleRowCountRef.current > 0 &&
          scrollParent.scrollHeight <= scrollParent.clientHeight + 1
        const reachedExactBottom = notScrollable || (distance <= 2 && movedDown)
        if (scrolledDownToBottom || reachedExactBottom) {
          wheelDetachGuardRef.current = 0
          userScrolledUpRef.current = false
          isAtBottomRef.current = true
          setIsAtBottom(true)
        } else {
          isAtBottomRef.current = false
          setIsAtBottom(false)
        }
        prevScrollTopRef.current = scrollParent.scrollTop
        recordStandaloneAnchor(isAtBottomRef.current)
        return
      }
      if (
        scrollParent.scrollTop < prevScrollTopRef.current - 1 &&
        scrollParent.scrollHeight > scrollParent.clientHeight + 1
      ) {
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
        prevScrollTopRef.current = scrollParent.scrollTop
        recordStandaloneAnchor(false)
        return
      }
      const near = distance <= AT_BOTTOM_THRESHOLD_PX
      isAtBottomRef.current = near
      setIsAtBottom(near)
      prevScrollTopRef.current = scrollParent.scrollTop
      recordStandaloneAnchor(near)
    }
    const handleWheel = (e: WheelEvent) => {
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(scrollParent)
      if (e.deltaY > 0) {
        wheelDetachGuardRef.current = 0
      }
      if (e.deltaY < 0 && scrollParent.scrollHeight > scrollParent.clientHeight + 1) {
        wheelDetachGuardRef.current = Date.now() + 250
        prevScrollTopRef.current = scrollParent.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
        recordStandaloneAnchor(false)
      }
    }
    const clearProgrammatic = (e: Event) => {
      programmaticClampTopRef.current = null
      clearUnclampedForwardHeight(scrollParent)
      if (
        e.type === 'keydown' &&
        'key' in e &&
        (e.key === 'PageUp' || e.key === 'ArrowUp' || e.key === 'Home') &&
        scrollParent.scrollHeight > scrollParent.clientHeight + 1
      ) {
        prevScrollTopRef.current = scrollParent.scrollTop
        userScrolledUpRef.current = true
        isAtBottomRef.current = false
        setIsAtBottom(false)
        recordStandaloneAnchor(false)
      }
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

  const cancelRestoreRafs = useCallback(() => {
    if (restoreRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(restoreRafRef.current)
      restoreRafRef.current = null
    }
    if (restoreConfirmRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(restoreConfirmRafRef.current)
      restoreConfirmRafRef.current = null
    }
    if (rangeCaptureRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(rangeCaptureRafRef.current)
      rangeCaptureRafRef.current = null
    }
  }, [])

  const clearVirtuosoRestoreGuard = useCallback(() => {
    restoreModeRef.current = 'none'
    restoringSessionRef.current = null
    restoreTargetIdxRef.current = null
    restoreTargetOffsetPxRef.current = 0
    restoreFallbackScrollTopRef.current = null
    restoreAttemptsRef.current = 0
    lastVirtuosoRangeRef.current = null
    if (restoreTimerRef.current !== null) {
      clearTimeout(restoreTimerRef.current)
      restoreTimerRef.current = null
    }
    cancelRestoreRafs()
  }, [cancelRestoreRafs])

  const runRestoreTickRef = useRef<((expectedSessionId: SessionId) => void) | null>(null)

  const scheduleAnchorStabilityClear = useCallback(
    (expectedSessionId: SessionId) => {
      if (restoreConfirmRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(restoreConfirmRafRef.current)
        restoreConfirmRafRef.current = null
      }
      const needsReconverge = (): boolean => {
        const curScroller = scrollParentRef.current
        const targetIdx = restoreTargetIdxRef.current
        if (
          !curScroller ||
          targetIdx === null ||
          restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS ||
          !hasRealVirtualizedItemGeometry(curScroller)
        ) {
          return false
        }
        const drift = getAnchoredItemDriftPx(curScroller, targetIdx, restoreTargetOffsetPxRef.current)
        return drift === null || Math.abs(drift) > 2
      }
      if (typeof requestAnimationFrame !== 'function') {
        if (restoringSessionRef.current === expectedSessionId && restoreModeRef.current === 'anchor') {
          clearVirtuosoRestoreGuard()
        }
        return
      }
      restoreConfirmRafRef.current = requestAnimationFrame(() => {
        restoreConfirmRafRef.current = null
        if (restoringSessionRef.current !== expectedSessionId || restoreModeRef.current !== 'anchor') {
          return
        }
        if (needsReconverge()) {
          runRestoreTickRef.current?.(expectedSessionId)
          return
        }
        restoreConfirmRafRef.current = requestAnimationFrame(() => {
          restoreConfirmRafRef.current = null
          if (restoringSessionRef.current !== expectedSessionId || restoreModeRef.current !== 'anchor') {
            return
          }
          if (needsReconverge()) {
            runRestoreTickRef.current?.(expectedSessionId)
            return
          }
          clearVirtuosoRestoreGuard()
        })
      })
    },
    [clearVirtuosoRestoreGuard],
  )

  const scheduleAnchorRestoreTick = useCallback(
    (expectedSessionId: SessionId) => {
      if (restoreModeRef.current === 'none' || restoringSessionRef.current !== expectedSessionId) {
        return
      }
      const runTick = () => {
        restoreRafRef.current = null
        const mode = restoreModeRef.current
        if (mode === 'none' || restoringSessionRef.current !== expectedSessionId) {
          return
        }
        const curScroller = scrollParentRef.current
        const hasMountedItems = Boolean(curScroller?.querySelector('[data-index]'))
        const hasScrollableHeight = Boolean(
          !curScroller || curScroller.scrollHeight > curScroller.clientHeight + 1,
        )
        // Gate attempt count on mounted `[data-index]` AND scrollable height (bounded by 1500ms timeout / 0ms user input).
        if (!hasMountedItems || !hasScrollableHeight) {
          if (typeof requestAnimationFrame === 'function') {
            restoreRafRef.current = requestAnimationFrame(runTick)
          }
          return
        }

        if (mode === 'anchor') {
          const targetIdx = restoreTargetIdxRef.current
          const fallbackScrollTop = restoreFallbackScrollTopRef.current

          // Defensive B3 fallback: restore scrollTop when topIndex & topSeq are both null.
          if (targetIdx === null) {
            if (fallbackScrollTop === null || fallbackScrollTop <= 0 || !curScroller) {
              clearVirtuosoRestoreGuard()
              return
            }
            const maxTop = Math.max(0, curScroller.scrollHeight - curScroller.clientHeight)
            const desiredTop = Math.min(fallbackScrollTop, maxTop)
            if (
              Math.abs(curScroller.scrollTop - desiredTop) <= 2 &&
              curScroller.scrollHeight >= fallbackScrollTop + curScroller.clientHeight - 2
            ) {
              scheduleAnchorStabilityClear(expectedSessionId)
              return
            }
            if (restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS) {
              scheduleAnchorStabilityClear(expectedSessionId)
              return
            }
            if (restoreConfirmRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
              cancelAnimationFrame(restoreConfirmRafRef.current)
              restoreConfirmRafRef.current = null
            }
            restoreAttemptsRef.current += 1
            curScroller.scrollTop = desiredTop
            prevScrollTopRef.current = curScroller.scrollTop
            if (
              Math.abs(curScroller.scrollTop - fallbackScrollTop) <= 2 ||
              restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS
            ) {
              scheduleAnchorStabilityClear(expectedSessionId)
            } else if (typeof requestAnimationFrame === 'function') {
              restoreRafRef.current = requestAnimationFrame(runTick)
            }
            return
          }

          const targetOffsetPx = restoreTargetOffsetPxRef.current
          const hasRealGeom = hasRealVirtualizedItemGeometry(curScroller)

          if (hasRealGeom && curScroller) {
            const drift = getAnchoredItemDriftPx(curScroller, targetIdx, targetOffsetPx)
            if (drift !== null && Math.abs(drift) <= 2) {
              scheduleAnchorStabilityClear(expectedSessionId)
              return
            }
            if (restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS) {
              scheduleAnchorStabilityClear(expectedSessionId)
              return
            }
            if (restoreConfirmRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
              cancelAnimationFrame(restoreConfirmRafRef.current)
              restoreConfirmRafRef.current = null
            }
            restoreAttemptsRef.current += 1
            if (drift !== null && Math.abs(drift) < curScroller.clientHeight) {
              const beforeTop = curScroller.scrollTop
              curScroller.scrollTop = Math.max(0, beforeTop + drift)
              prevScrollTopRef.current = curScroller.scrollTop
              const afterDrift = getAnchoredItemDriftPx(curScroller, targetIdx, targetOffsetPx)
              if (
                (afterDrift !== null && Math.abs(afterDrift) <= 2) ||
                Math.abs(curScroller.scrollTop - beforeTop) < 0.5
              ) {
                scheduleAnchorStabilityClear(expectedSessionId)
              } else if (typeof requestAnimationFrame === 'function') {
                restoreRafRef.current = requestAnimationFrame(runTick)
              }
              return
            }
            virtuosoRef.current?.scrollToIndex({
              index: targetIdx,
              align: 'start',
              ...(targetOffsetPx !== 0 ? { offset: -targetOffsetPx } : {}),
              behavior: 'auto',
            })
            if (typeof requestAnimationFrame === 'function') {
              restoreRafRef.current = requestAnimationFrame(runTick)
            }
            return
          }

          // Legacy flat-mock DOM fallback (V47 tests where `hasRealVirtualizedItemGeometry` is false).
          const lastRange = lastVirtuosoRangeRef.current
          if (lastRange !== null && Math.abs(lastRange.startIndex - targetIdx) <= 1) {
            scheduleAnchorStabilityClear(expectedSessionId)
            return
          }
          if (restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS) {
            scheduleAnchorStabilityClear(expectedSessionId)
            return
          }
          if (restoreConfirmRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
            cancelAnimationFrame(restoreConfirmRafRef.current)
            restoreConfirmRafRef.current = null
          }
          restoreAttemptsRef.current += 1
          virtuosoRef.current?.scrollToIndex({
            index: targetIdx,
            align: 'start',
            ...(targetOffsetPx !== 0 ? { offset: -targetOffsetPx } : {}),
            behavior: 'auto',
          })
          return
        }

        // 'bottom' mode: drive scrollToIndex to last row + sync scroll element to bottom.
        const curLastIdx = Math.max(0, visibleRowCountRef.current - 1)
        const lastRange = lastVirtuosoRangeRef.current
        if (
          isVirtuosoScrollerAtBottom(curScroller, lastRange, visibleRowCountRef.current) ||
          restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS
        ) {
          clearVirtuosoRestoreGuard()
          return
        }
        restoreAttemptsRef.current += 1
        virtuosoRef.current?.scrollToIndex({
          index: curLastIdx,
          align: 'end',
          behavior: 'auto',
        })
        if (curScroller) {
          advanceScrollElementToBottom(curScroller, true)
          prevScrollTopRef.current = curScroller.scrollTop
        }
      }

      if (typeof requestAnimationFrame === 'function') {
        if (restoreRafRef.current === null) {
          restoreRafRef.current = requestAnimationFrame(runTick)
        }
      } else {
        runTick()
      }
    },
    [clearVirtuosoRestoreGuard, scheduleAnchorStabilityClear],
  )

  useLayoutEffect(() => {
    runRestoreTickRef.current = scheduleAnchorRestoreTick
  }, [scheduleAnchorRestoreTick])

  useEffect(() => {
    if (!scrollParent) return
    const onUserScrollIntent = () => {
      if (restoreModeRef.current !== 'none' || restoringSessionRef.current !== null) {
        clearVirtuosoRestoreGuard()
      }
    }
    scrollParent.addEventListener('wheel', onUserScrollIntent, { passive: true })
    scrollParent.addEventListener('pointerdown', onUserScrollIntent, { passive: true })
    scrollParent.addEventListener('touchstart', onUserScrollIntent, { passive: true })
    scrollParent.addEventListener('keydown', onUserScrollIntent, { passive: true })
    return () => {
      scrollParent.removeEventListener('wheel', onUserScrollIntent)
      scrollParent.removeEventListener('pointerdown', onUserScrollIntent)
      scrollParent.removeEventListener('touchstart', onUserScrollIntent)
      scrollParent.removeEventListener('keydown', onUserScrollIntent)
    }
  }, [scrollParent, clearVirtuosoRestoreGuard])

  useEffect(
    () => () => {
      clearVirtuosoRestoreGuard()
      if (clampRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(clampRafRef.current)
        clampRafRef.current = null
      }
    },
    [clearVirtuosoRestoreGuard],
  )

  useLayoutEffect(() => {
    const sessionChanged = !Object.is(prevSessionIdRef.current, sessionId)
    prevSessionIdRef.current = sessionId
    const prevVisibleCount = prevVisibleCountRef.current
    prevVisibleCountRef.current = visibleRows.length
    visibleRowCountRef.current = visibleRows.length
    const coldHydrated = prevVisibleCount === 0 && visibleRows.length > 0
    const prevHadLiveTurn = prevHadLiveTurnRef.current
    prevHadLiveTurnRef.current = hasLiveTurn

    // Pre-arm restoreModeRef before Virtuoso mounts on Render 2 so its child mount
    // layout effect cannot pollute the saved anchor with an initial rangeChanged(0).
    if (!scrollHost.resolved) {
      if (isVirtualized && sessionId && visibleRows.length > 0 && highlightedSeq == null) {
        const savedAnchor = getSessionScrollAnchor(sessionId)
        const restoreScrolledUp = Boolean(savedAnchor && !savedAnchor.isAtBottom)
        if (restoreScrolledUp) {
          const targetIdx = resolveRestoreTargetIdx(savedAnchor, visibleRows)
          const fallbackTop =
            targetIdx === null && savedAnchor && savedAnchor.scrollTop > 0 ? savedAnchor.scrollTop : null
          if (targetIdx !== null || fallbackTop !== null) {
            restoreModeRef.current = 'anchor'
            restoringSessionRef.current = sessionId
            restoreTargetIdxRef.current = targetIdx
            restoreTargetOffsetPxRef.current = savedAnchor?.topSeqOffsetPx ?? 0
            restoreFallbackScrollTopRef.current = fallbackTop
            restoreAttemptsRef.current = 0
          }
        } else {
          restoreModeRef.current = 'bottom'
          restoringSessionRef.current = sessionId
          restoreTargetIdxRef.current = visibleRows.length - 1
          restoreTargetOffsetPxRef.current = 0
          restoreFallbackScrollTopRef.current = null
          restoreAttemptsRef.current = 0
        }
      }
      return
    }

    const scroller = scrollParentRef.current
    const needsPositioning =
      sessionChanged ||
      coldHydrated ||
      positionedStateRef.current === null ||
      !Object.is(positionedStateRef.current.sessionId, sessionId) ||
      (isVirtualized && !positionedStateRef.current.virtualized)

    if (needsPositioning) {
      clearVirtuosoRestoreGuard()
      programmaticClampTopRef.current = null
      positionedStateRef.current = { sessionId, virtualized: isVirtualized }
      const savedAnchor = getSessionScrollAnchor(sessionId)
      const restoreScrolledUp = Boolean(savedAnchor && !savedAnchor.isAtBottom)
      userScrolledUpRef.current = restoreScrolledUp
      isAtBottomRef.current = !restoreScrolledUp
      setIsAtBottom(!restoreScrolledUp)
      if (isVirtualized && visibleRows.length > 0 && highlightedSeq == null) {
        if (restoreScrolledUp) {
          const targetIdx = resolveRestoreTargetIdx(savedAnchor, visibleRows)
          const fallbackTop =
            targetIdx === null && savedAnchor && savedAnchor.scrollTop > 0 ? savedAnchor.scrollTop : null
          if ((targetIdx !== null || fallbackTop !== null) && sessionId) {
            restoreModeRef.current = 'anchor'
            restoringSessionRef.current = sessionId
            restoreTargetIdxRef.current = targetIdx
            restoreTargetOffsetPxRef.current = savedAnchor?.topSeqOffsetPx ?? 0
            restoreFallbackScrollTopRef.current = fallbackTop
            restoreAttemptsRef.current = 0
            restoreTimerRef.current = setTimeout(() => {
              if (restoringSessionRef.current === sessionId && restoreModeRef.current !== 'none') {
                clearVirtuosoRestoreGuard()
              }
            }, VIRTUOSO_RESTORE_TIMEOUT_MS)
            // Actively schedule restore tick here (eliminates B4a child-before-parent restoreRafRef suicide).
            scheduleAnchorRestoreTick(sessionId)
          }
        } else if (!hostProvidesScrollPill || hostIsAtBottomRef.current !== false) {
          const lastIdx = visibleRows.length - 1
          if (sessionId) {
            restoreModeRef.current = 'bottom'
            restoringSessionRef.current = sessionId
            restoreTargetIdxRef.current = lastIdx
            restoreTargetOffsetPxRef.current = 0
            restoreFallbackScrollTopRef.current = null
            restoreAttemptsRef.current = 0
            restoreTimerRef.current = setTimeout(() => {
              if (restoringSessionRef.current === sessionId && restoreModeRef.current !== 'none') {
                clearVirtuosoRestoreGuard()
              }
            }, VIRTUOSO_RESTORE_TIMEOUT_MS)
          }
          if (scroller) {
            advanceScrollElementToBottom(scroller, true)
            prevScrollTopRef.current = scroller.scrollTop
          }
        }
      }
    }

    const liveTurnCollapsed = prevHadLiveTurn && !hasLiveTurn
    if (isVirtualized && liveTurnCollapsed) {
      // B1 (INV-V38-D10 Rule 3): When ChatView owns scrolling, derive follow strictly from
      // authoritative `hostIsAtBottom` (never from unmaintained local refs).
      const follow = hostProvidesScrollPill
        ? hostIsAtBottom === true
        : isAtBottomRef.current && !userScrolledUpRef.current
      if (!follow && restoreModeRef.current === 'bottom') {
        clearVirtuosoRestoreGuard()
      }
      if (follow && visibleRows.length > 0) {
        virtuosoRef.current?.scrollToIndex({
          index: visibleRows.length - 1,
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
    scrollHost.resolved,
    scrollParent,
    isVirtualized,
    entries.length,
    visibleRows,
    highlightedSeq,
    hasLiveTurn,
    liveTurnText,
    liveTurnReasoning,
    liveTurnReceiptsLen,
    clearVirtuosoRestoreGuard,
    scheduleAnchorRestoreTick,
  ])

  // Preserve divider scroll anchor on expand/collapse so viewport does not jump.
  useLayoutEffect(() => {
    const anchor = foldAnchorRef.current
    if (!anchor) return
    foldAnchorRef.current = null
    const scroller = scrollParentRef.current
    const divEl = listRef.current?.querySelector<HTMLElement>(`[data-rotation-id="${anchor.rotationId}"]`)
    if (!scroller || !divEl) return
    const delta = divEl.getBoundingClientRect().top - anchor.prevTop
    if (Math.abs(delta) > 0.5) scroller.scrollTop += delta
  }, [expandedRotationIds])

  const handleTogglePrevSegment = useCallback(
    (rotationId: string) => {
      if (!sessionId) return
      const divEl = listRef.current?.querySelector<HTMLElement>(`[data-rotation-id="${rotationId}"]`)
      if (divEl) foldAnchorRef.current = { rotationId, prevTop: divEl.getBoundingClientRect().top }
      toggleContextEpochSegmentExpanded(sessionId, rotationId)
    },
    [sessionId, toggleContextEpochSegmentExpanded],
  )

  // V43-TRACK-C (INV-V43-12): Deterministic 3-phase jump for global search & epoch navigation:
  // 1) Detach auto-bottom / suppress follow so expanding a collapsed epoch never snaps to bottom;
  // 2) Expand target collapsed epoch & wait for `scrollHost.resolved`;
  // 3) Center target via Virtuoso `scrollToIndex` / `scrollIntoView` with bounded 3-frame settle, then start highlight pulse.
  useEffect(() => {
    if (highlightedSeq == null || !sessionId) return
    // Phase 1: Detach stick-to-bottom immediately before any epoch expansion mutates scrollHeight.
    clearVirtuosoRestoreGuard()
    userScrolledUpRef.current = true
    isAtBottomRef.current = false
    onProgrammaticJumpStart?.()

    // Phase 2: Expand hidden collapsed epoch if target is folded, then wait for scrollHost.resolved.
    const isHidden = !visibleRows.some((r) => r.entry.seq === highlightedSeq) && entries.some((e) => e.seq === highlightedSeq)
    if (isHidden) {
      expandContextEpochForSeq(sessionId, highlightedSeq)
      return
    }
    if (!scrollHost.resolved) return

    const targetIdx = visibleRows.findIndex((r) => r?.entry?.seq === highlightedSeq)
    if (targetIdx < 0) return

    // Phase 3: Center target with bounded 2-3 frame settle correction for virtualized/async height drift.
    let cancelled = false
    const rafIds: number[] = []
    const alignTarget = () => {
      if (isVirtualized) {
        virtuosoRef.current?.scrollToIndex({
          index: targetIdx,
          align: 'center',
          behavior: 'auto',
        })
      }
      const targetEl = listRef.current?.querySelector<HTMLElement>(`[data-entry-seq="${highlightedSeq}"]`)
      if (targetEl) {
        const scroller = scrollParentRef.current
        if (scroller && !isVirtualized) {
          targetEl.scrollIntoView?.({ behavior: 'auto', block: 'center' })
        } else if (targetEl && isVirtualized && scroller) {
          const sRect = scroller.getBoundingClientRect()
          const tRect = targetEl.getBoundingClientRect()
          if (sRect.height > 0 && tRect.height > 0) {
            const desiredCenter = sRect.top + sRect.height / 2
            const actualCenter = tRect.top + tRect.height / 2
            const drift = actualCenter - desiredCenter
            if (Math.abs(drift) > 24) {
              scroller.scrollTop = Math.max(0, scroller.scrollTop + drift)
            }
          }
        } else if (!scroller) {
          targetEl.scrollIntoView?.({ behavior: 'auto', block: 'center' })
        }
      }
    }

    const finishJumpSettle = () => {
      const scroller = scrollParentRef.current
      if (scroller) {
        prevScrollTopRef.current = scroller.scrollTop
        const virtAnchor = isVirtualized && hasRealVirtualizedItemGeometry(scroller)
          ? captureVirtualizedTopAnchor(scroller)
          : null
        const settledSeq = virtAnchor ? null : captureNonVirtualizedTopSeq(scroller)
        const settledBlock = virtAnchor ? null : captureViewportBlockAnchor(scroller)
        const settledPatch = virtAnchor
          ? {
              scrollTop: scroller.scrollTop,
              isAtBottom: false,
              topIndex: virtAnchor.topIndex,
              topSeq: virtAnchor.topSeq,
              topSeqOffsetPx: virtAnchor.topSeqOffsetPx,
              blockAnchor: null,
            }
          : {
              scrollTop: scroller.scrollTop,
              isAtBottom: false,
              topIndex: null,
              topSeq: settledSeq?.topSeq ?? highlightedSeq,
              topSeqOffsetPx: settledSeq?.topSeqOffsetPx ?? null,
              blockAnchor: settledBlock,
            }
        if (onSyncSettledAnchor) {
          onSyncSettledAnchor(settledPatch)
        } else {
          recordSessionScrollAnchor(sessionId, settledPatch)
        }
      }
      onJumpSettled?.(sessionId, highlightedSeq)
    }

    alignTarget()
    if (typeof requestAnimationFrame === 'function') {
      let frame = 0
      const settle = () => {
        if (cancelled) return
        frame += 1
        alignTarget()
        if (frame < 3) {
          rafIds.push(requestAnimationFrame(settle))
        } else {
          finishJumpSettle()
        }
      }
      rafIds.push(requestAnimationFrame(settle))
    } else {
      finishJumpSettle()
    }

    return () => {
      cancelled = true
      if (typeof cancelAnimationFrame === 'function') {
        for (const id of rafIds) cancelAnimationFrame(id)
      }
    }
  }, [
    highlightedSeq,
    sessionId,
    visibleRows,
    entries,
    isVirtualized,
    scrollHost.resolved,
    clearVirtuosoRestoreGuard,
    expandContextEpochForSeq,
    onProgrammaticJumpStart,
    onJumpSettled,
    onSyncSettledAnchor,
  ])

  const switchoverTurnIds = useMemo(() => {
    const ids = new Set<string>()
    for (const entry of entries) {
      if (entry.kind.kind === 'switchover_notice') {
        ids.add(entry.kind.trace.turn_id)
      }
    }
    return ids
  }, [entries])

  // Precompute previous user prompt and turn-failure assistant indices per entry in O(N) so
  // virtualized item rendering stays O(1).
  // INV-V46-SEC3-05 / INV-V48-SEC6-04: Suppress blind retry on any assistant_message row followed in the
  // same turn (before the next user_message or context_epoch_divider) by a workspace-modified failure
  // or unknown_side_effect_in_flight system_notice.
  // INV-V410-SEC5-07: Mark any assistant_message followed in the same turn by a failure system_notice
  // so failed recovery rows never show the tools-completed summary note.
  const { retryPrompts, failedTurnAssistantIndices } = useMemo(() => {
    const out: Array<string | null> = new Array(entries.length).fill(null)
    const failed = new Set<number>()
    let lastUserPrompt: string | null = null
    let turnAssistantIndices: number[] = []
    for (let i = 0; i < entries.length; i += 1) {
      const k = entries[i].kind
      if (k.kind === 'user_message') {
        if (k.text.trim()) {
          lastUserPrompt = k.text
        }
        turnAssistantIndices = []
      } else if (k.kind === 'context_epoch_divider') {
        turnAssistantIndices = []
      } else if (k.kind === 'assistant_message') {
        out[i] = lastUserPrompt
        turnAssistantIndices.push(i)
      } else if (k.kind === 'system_notice') {
        const blocksBlindRetry =
          k.code === 'unknown_side_effect_in_flight' || hasModifiedWorkspaceFailure(k.message)
        const isFailureNotice =
          blocksBlindRetry ||
          k.severity === 'alert' ||
          isStructuredSystemNoticeError(k.code, k.message)
        if (isFailureNotice) {
          for (const idx of turnAssistantIndices) {
            failed.add(idx)
          }
        }
        if (blocksBlindRetry) {
          for (const idx of turnAssistantIndices) {
            out[idx] = null
          }
          turnAssistantIndices = []
        }
      }
    }
    return { retryPrompts: out, failedTurnAssistantIndices: failed }
  }, [entries])

  const computeItemKey = useCallback((idx: number, row?: { entry?: TimelineEntry }) => {
    const entry = row?.entry
    if (!entry) return `missing-${idx}`
    return entry.kind.kind === 'switchover_notice'
      ? `sw-${entry.kind.trace.turn_id}-${entry.kind.trace.from_attempt_epoch}-${entry.kind.trace.to_attempt_epoch}`
      : String(entry.seq)
  }, [])

  const renderItem = useCallback(
    (
      idx: number,
      row?: {
        entry?: TimelineEntry
        origIdx: number
        prevSegmentCount: number
        prevSegmentLastSeq: number | null
        isPrevExpanded: boolean
        regionId: string | undefined
      },
    ) => {
      if (!row?.entry) return null
      const { entry, origIdx, prevSegmentCount, prevSegmentLastSeq, isPrevExpanded, regionId } = row
      const prevEntry = idx > 0 ? visibleRows[idx - 1]?.entry ?? null : null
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
      const rotationId = entry.kind.kind === 'context_epoch_divider' ? entry.kind.rotation_id : ''
      const fullTextPending = isEntryFullTextPending(entry, Boolean(hydrationErrorsBySeq?.[entry.seq]))

      return (
        <div
          id={regionId ?? `timeline-row-${entry.seq}`}
          data-row-seq={entry.seq}
          data-full-text-pending={fullTextPending ? 'true' : undefined}
          className={`min-w-0 w-full flow-root ${rowPaddingClass}`}
        >
          <ChatMessageItem
            entry={entry}
            sessionId={sessionId}
            isGroupChat={isGroupChat}
            isGroupedContinuation={isGroupedContinuation}
            spacingClass=""
            spacingKind={spacingKind}
            retryPrompt={retryPrompts[origIdx] ?? null}
            hasTurnFailureNotice={failedTurnAssistantIndices.has(origIdx)}
            liveTurnActive={hasLiveTurn || sessionRunning}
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
            workspaceScopeId={workspaceScopeId}
            effectivePermissionMode={effectivePermissionMode}
            workspaceBound={workspaceBound}
            fullTextHydrationError={hydrationErrorsBySeq?.[entry.seq] ?? null}
            onRetryFullTextHydration={onRetryFullTextHydration}
            onOpenFile={onOpenFile}
            onOpenLocalPreviewFile={onOpenLocalPreviewFile}
            onResolveApproval={onResolveApproval}
            onContinueTruncatedTurn={onContinueTruncatedTurn}
            continuingTruncated={continuingTruncated}
            prevSegmentCount={prevSegmentCount}
            prevSegmentRegionId={rotationId ? `segment-region-${rotationId}` : ''}
            isPrevSegmentExpanded={isPrevExpanded}
            onTogglePrevSegmentExpanded={rotationId ? () => handleTogglePrevSegment(rotationId) : undefined}
            onForkFromPrevSegment={
              prevSegmentLastSeq != null && onForkFromHere ? () => void onForkFromHere(prevSegmentLastSeq) : undefined
            }
          />
        </div>
      )
    },
    [
      visibleRows,
      switchoverTurnIds,
      retryPrompts,
      failedTurnAssistantIndices,
      sessionId,
      isGroupChat,
      hasLiveTurn,
      sessionRunning,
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
      workspaceScopeId,
      effectivePermissionMode,
      workspaceBound,
      hydrationErrorsBySeq,
      onRetryFullTextHydration,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
      onContinueTruncatedTurn,
      continuingTruncated,
      handleTogglePrevSegment,
    ],
  )

  const liveTurnSwitched = Boolean(
    visibleLiveTurn &&
      (visibleLiveTurn.attempt_epoch > 1 || switchoverTurnIds.has(visibleLiveTurn.turn_id)),
  )

  const virtuosoContext = useMemo<VirtuosoListContext>(
    () => ({
      visibleLiveTurn,
      pendingTransition,
      onCancelTransition: sessionId ? () => cancelPendingContextEpochTransition(sessionId) : undefined,
      hasEntries: visibleRows.length > 0,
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
      workspaceScopeId,
      effectivePermissionMode,
      workspaceBound,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
    }),
    [
      visibleLiveTurn,
      pendingTransition,
      cancelPendingContextEpochTransition,
      visibleRows.length,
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
      workspaceScopeId,
      effectivePermissionMode,
      workspaceBound,
      onOpenFile,
      onOpenLocalPreviewFile,
      onResolveApproval,
    ],
  )

  const handleVirtuosoAtBottomChange = useCallback(
    (atBottom: boolean) => {
      if (hostProvidesScrollPill) return
      if (restoreModeRef.current === 'anchor') return
      if (userScrolledUpRef.current && atBottom) return
      isAtBottomRef.current = atBottom
      setIsAtBottom(atBottom)
    },
    [hostProvidesScrollPill],
  )

  const handleVirtuosoRangeChanged = useCallback(
    (range: { startIndex: number; endIndex: number }) => {
      if (!sessionId) return
      lastVirtuosoRangeRef.current = range
      // INV-V47-TAIL-02 & INV-V47-SEC3/SEC4: Catch child-before-parent rangeChanged on
      // session switch, initial mount, or cold hydration (`0 -> N`) before useLayoutEffect runs.
      if (
        restoreModeRef.current === 'none' &&
        highlightedSeq == null &&
        visibleRows.length > 0 &&
        (!Object.is(prevSessionIdRef.current, sessionId) ||
          prevVisibleCountRef.current === 0 ||
          positionedStateRef.current === null ||
          !Object.is(positionedStateRef.current.sessionId, sessionId) ||
          (isVirtualized && !positionedStateRef.current.virtualized))
      ) {
        const pendingSaved = getSessionScrollAnchor(sessionId)
        if (pendingSaved && !pendingSaved.isAtBottom) {
          const pendingIdx = resolveRestoreTargetIdx(pendingSaved, visibleRows)
          const pendingFallbackTop =
            pendingIdx === null && pendingSaved.scrollTop > 0 ? pendingSaved.scrollTop : null
          if (pendingIdx !== null || pendingFallbackTop !== null) {
            restoreModeRef.current = 'anchor'
            restoringSessionRef.current = sessionId
            restoreTargetIdxRef.current = pendingIdx
            restoreTargetOffsetPxRef.current = pendingSaved.topSeqOffsetPx ?? 0
            restoreFallbackScrollTopRef.current = pendingFallbackTop
            restoreAttemptsRef.current = 0
          }
        } else {
          restoreModeRef.current = 'bottom'
          restoringSessionRef.current = sessionId
          restoreTargetIdxRef.current = visibleRows.length - 1
          restoreTargetOffsetPxRef.current = 0
          restoreFallbackScrollTopRef.current = null
          restoreAttemptsRef.current = 0
        }
      }

      // Drive restore tick while restoreModeRef is active, and NEVER call
      // recordSessionScrollAnchor with overscan rangeChanged while restoring.
      if (restoreModeRef.current !== 'none') {
        if (restoringSessionRef.current !== sessionId) {
          return
        }
        if (restoreModeRef.current === 'anchor') {
          if (restoreTargetIdxRef.current === null && restoreFallbackScrollTopRef.current === null) {
            clearVirtuosoRestoreGuard()
            return
          }
          scheduleAnchorRestoreTick(sessionId)
          return
        }

        const lastIdx = visibleRows.length - 1
        if (lastIdx < 0) {
          clearVirtuosoRestoreGuard()
          return
        }
        if (
          isVirtuosoScrollerAtBottom(scrollParentRef.current, range, visibleRows.length) ||
          restoreAttemptsRef.current >= VIRTUOSO_RESTORE_MAX_ATTEMPTS
        ) {
          clearVirtuosoRestoreGuard()
          return
        }
        scheduleAnchorRestoreTick(sessionId)
        return
      }

      // Real DOM geometry: record true viewport top item (immune to increaseViewportBy.top = 320 overscan),
      // and schedule a post-commit rAF capture so fast jumps reflect Virtuoso's committed `[data-index]` & `paddingTop`.
      const scroller = scrollParentRef.current
      if (hasRealVirtualizedItemGeometry(scroller)) {
        const captured = captureVirtualizedTopAnchor(scroller)
        if (captured) {
          recordSessionScrollAnchor(sessionId, {
            scrollTop: scroller!.scrollTop,
            topIndex: captured.topIndex,
            topSeq: captured.topSeq,
            topSeqOffsetPx: captured.topSeqOffsetPx,
          })
        }
        if (typeof requestAnimationFrame === 'function') {
          if (rangeCaptureRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
            cancelAnimationFrame(rangeCaptureRafRef.current)
          }
          const expectedSid = sessionId
          rangeCaptureRafRef.current = requestAnimationFrame(() => {
            rangeCaptureRafRef.current = null
            if (restoreModeRef.current !== 'none' || currentSessionIdRef.current !== expectedSid) {
              return
            }
            const curScroller = scrollParentRef.current
            const postCaptured = captureVirtualizedTopAnchor(curScroller)
            if (postCaptured && curScroller) {
              recordSessionScrollAnchor(expectedSid, {
                scrollTop: curScroller.scrollTop,
                topIndex: postCaptured.topIndex,
                topSeq: postCaptured.topSeq,
                topSeqOffsetPx: postCaptured.topSeqOffsetPx,
              })
            }
          })
        }
        return
      }

      // Legacy flat-mock fallback (preserves 100% compatibility with V47 jsdom/HappyDOM tests).
      const topRow = visibleRows[range.startIndex]
      if (!topRow) return
      recordSessionScrollAnchor(sessionId, {
        topIndex: range.startIndex,
        topSeq: topRow.entry.seq,
      })
    },
    [
      sessionId,
      isVirtualized,
      visibleRows,
      highlightedSeq,
      clearVirtuosoRestoreGuard,
      scheduleAnchorRestoreTick,
    ],
  )

  const handleJumpToBottom = () => {
    clearVirtuosoRestoreGuard()
    userScrolledUpRef.current = false
    isAtBottomRef.current = true
    setIsAtBottom(true)
    if (isVirtualized && visibleRows.length > 0) {
      virtuosoRef.current?.scrollToIndex({
        index: visibleRows.length - 1,
        align: 'end',
        behavior: 'auto',
      })
    }
    advanceScrollElementToBottom(scrollParentRef.current)
    if (scrollParentRef.current) {
      prevScrollTopRef.current = scrollParentRef.current.scrollTop
    }
    if (sessionId) {
      const lastIdx = Math.max(0, visibleRows.length - 1)
      recordSessionScrollAnchor(sessionId, {
        scrollTop: scrollParentRef.current?.scrollTop ?? 0,
        isAtBottom: true,
        topIndex: visibleRows.length > 0 ? lastIdx : null,
        topSeq: visibleRows[lastIdx]?.entry.seq ?? null,
        topSeqOffsetPx: null,
      })
    }
  }

  // Keep `initialItemCount` strictly for layout-less test DOMs via conditional spread so real
  // browsers/WKWebView never see `"initialItemCount" in props` (eliminating react-virtuoso@4.18.13
  // Issue #547 NaN poisoning), and omit `initialTopMostItemIndex` + set `defaultItemHeight={120}`
  // so Virtuoso never locks into `visibility: "hidden"` / `items: []` or the 4-frame sub-pixel deadlock.
  const initialItemCount = Math.min(visibleRows.length, VIRTUAL_INITIAL_ITEM_CAP)

  return (
    <div
      ref={handleListRef}
      className="relative flex min-w-0 w-full flex-col [overflow-anchor:none]"
      style={{ overflowAnchor: 'none' }}
      data-slot="chat-message-list"
      data-virtualized={isVirtualized ? 'true' : 'false'}
      data-total-items={entries.length}
    >
      {archivedEpochNos.size > 0 && (
        <div
          data-slot="timeline-archived-segments-bar"
          className="mb-3 flex w-full items-center justify-center"
        >
          <button
            type="button"
            data-timeline-archived-toggle
            aria-expanded={effectiveArchivedExpanded}
            onClick={() => setArchivedExpanded(!effectiveArchivedExpanded)}
            className="hx-focus inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-full bg-inset px-3 text-[11.5px] text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink"
          >
            {effectiveArchivedExpanded ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
            <span>{t('contextSegment.archivedCount', { count: archivedEpochNos.size })}</span>
          </button>
        </div>
      )}
      {isVirtualized ? (
        scrollHost.resolved && (
          <Virtuoso
            key={isTestDom ? `test-${sessionId ?? ''}-${initialItemCount}` : `virt-${sessionId ?? ''}`}
            ref={virtuosoRef}
            data={visibleRows}
            context={virtuosoContext}
            components={VIRTUOSO_COMPONENTS}
            customScrollParent={scrollParent}
            useWindowScroll={false}
            defaultItemHeight={120}
            {...(isTestDom ? { initialItemCount } : {})}
            computeItemKey={computeItemKey}
            itemContent={renderItem}
            rangeChanged={handleVirtuosoRangeChanged}
            followOutput={false}
            atBottomStateChange={handleVirtuosoAtBottomChange}
            atBottomThreshold={AT_BOTTOM_THRESHOLD_PX}
            increaseViewportBy={{ top: 320, bottom: 320 }}
            style={scrollParent ? { minHeight: 1 } : { height: '100%', minHeight: 240 }}
          />
        )
      ) : (
        <>
          {visibleRows.map((row, idx) => (
            <div key={computeItemKey(idx, row)} className="min-w-0 w-full">
              {renderItem(idx, row)}
            </div>
          ))}
          {contextEpochBucket.pendingTransition && sessionId && (
            <ContextEpochTransitionRow
              transition={contextEpochBucket.pendingTransition}
              onCancel={() => cancelPendingContextEpochTransition(sessionId)}
            />
          )}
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
                workspaceScopeId={workspaceScopeId}
                effectivePermissionMode={effectivePermissionMode}
                workspaceBound={workspaceBound}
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
