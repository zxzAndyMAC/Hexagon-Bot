// V38-DELTA-UI-EPOCH: Right overlay 340px EpochHistoryDrawer with search, rename, archive, fork & focus hygiene.
import { useEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Archive, ArchiveRestore, ChevronDown, ChevronRight, GitBranch, LocateFixed, Pencil, Search, X } from 'lucide-react'
import type { Bot, BotId, EpochInheritMode, SafeU64, SessionId, TimelineEntry, UuidV7 } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isComposingEvent } from '@/keymap'
import { selectSessionContextEpochBucket, type BotContextEpochSummaryCompat } from '@/stores/sessionEpochSlice'
import { BotAvatarWithPresence, type CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'

interface SegmentVm {
  epochNo: number; representativeId: UuidV7; allIds: UuidV7[]; title: string; isActive: boolean; archivedInUi: boolean
  inheritMode: EpochInheritMode; createdAtMs: SafeU64 | null; memberBotIds: BotId[]; startSeq: SafeU64; endSeq: SafeU64
  firstEntrySeq: SafeU64 | null; dividerSeq: SafeU64 | null; messageCount: number; capsuleId: UuidV7 | null
  beforePct: number | null; afterPct: number | null; tokensSaved: SafeU64 | null
}
interface SegmentSearchHit { seq: SafeU64; snippet: string; matchStart: number; matchLen: number }

export interface EpochHistoryDrawerProps {
  sessionId: SessionId; open: boolean; onClose: () => void; triggerRef: React.RefObject<HTMLButtonElement | null>
  bots: Bot[]; isGroupChat: boolean; resolveBotAvatar: (botId: string, hash?: string | null) => CustomAvatarMeta | undefined
}

const HIGHLIGHT_CLEAR_MS = 2600
let drawerHighlightTimer: ReturnType<typeof setTimeout> | null = null
function clearHighlightTimer() {
  if (drawerHighlightTimer) { clearTimeout(drawerHighlightTimer); drawerHighlightTimer = null }
}
function scheduleHighlightClear(sessionId: SessionId, seq: SafeU64) {
  clearHighlightTimer()
  drawerHighlightTimer = setTimeout(() => {
    drawerHighlightTimer = null
    const cur = useAppStore.getState().highlightedMessageSeq
    if (cur && cur.sessionId === sessionId && cur.seq === seq) {
      useAppStore.setState({ highlightedMessageSeq: null })
    }
  }, HIGHLIGHT_CLEAR_MS)
}
const fmtApprox = (n: number): string => (n >= 1_000_000 ? `~${(n / 1_000_000).toFixed(1)}M` : n >= 1_000 ? `~${Math.round(n / 1_000)}k` : `~${n}`)
const fmtTime = (ms: SafeU64): string => { try { return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) } catch { return '' } }

function buildSegments(contextEpochs: readonly BotContextEpochSummaryCompat[], entries: readonly TimelineEntry[], win: SafeU64): SegmentVm[] {
  const byNo = new Map<number, BotContextEpochSummaryCompat[]>()
  for (const item of contextEpochs) {
    if (item.status === 'reverted') continue
    const arr = byNo.get(item.epoch_no) ?? []; arr.push(item); byNo.set(item.epoch_no, arr)
  }
  const sortedNos = [...byNo.keys()].sort((a, b) => a - b)
  const dividers = entries.filter((e) => e.kind.kind === 'context_epoch_divider' && e.kind.undo_state !== 'reverted')
  const maxEntrySeq = entries.length > 0 ? entries[entries.length - 1].seq : 0

  return sortedNos.map((epochNo, idx) => {
    const items = byNo.get(epochNo) ?? []; const first = items[0]
    const startSeq = Math.min(...items.map((i) => i.boundary_seq ?? 0))
    const nextDiv = dividers.find((d) => d.kind.kind === 'context_epoch_divider' && d.kind.epoch_no === (sortedNos[idx + 1] ?? -1))
    const curDiv = dividers.find((d) => d.kind.kind === 'context_epoch_divider' && d.kind.epoch_no === epochNo)
    const endSeq = nextDiv ? Math.max(startSeq, nextDiv.seq - 1) : maxEntrySeq
    const segEntries = entries.filter((e) => e.seq > startSeq && e.seq <= endSeq)
    const msgs = segEntries.filter((e) => e.kind.kind === 'user_message' || e.kind.kind === 'assistant_message')
    const firstMsg = msgs[0]?.kind.kind === 'user_message' ? msgs[0].kind.text : msgs[0]?.kind.kind === 'assistant_message' ? msgs[0].kind.text : ''
    const dk = curDiv?.kind.kind === 'context_epoch_divider' ? curDiv.kind : null
    return {
      epochNo, representativeId: first.context_epoch_id, allIds: items.map((i) => i.context_epoch_id),
      title: first.title?.trim() || firstMsg.trim().slice(0, 36) || `#${epochNo}`,
      isActive: items.some((i) => i.status === 'active'), archivedInUi: items.every((i) => Boolean(i.archived_in_ui)),
      inheritMode: first.inherit_mode ?? 'handoff_capsule',
      createdAtMs: first.created_at_ms ?? curDiv?.timestamp_ms ?? msgs[0]?.timestamp_ms ?? segEntries[0]?.timestamp_ms ?? null,
      memberBotIds: [...new Set(items.map((i) => i.bot_id))], startSeq, endSeq,
      firstEntrySeq: msgs[0]?.seq ?? segEntries[0]?.seq ?? null, dividerSeq: curDiv?.seq ?? null,
      messageCount: msgs.length, capsuleId: first.capsule_id ?? null,
      beforePct: dk?.tokens_before != null && win > 0 ? Math.min(100, Math.round((dk.tokens_before / win) * 100)) : null,
      afterPct: dk?.tokens_after != null && win > 0 ? Math.min(100, Math.round((dk.tokens_after / win) * 100)) : null,
      tokensSaved:
        dk?.tokens_before != null && dk?.tokens_after != null && dk.tokens_before > 0
          ? Math.max(0, dk.tokens_before - dk.tokens_after)
          : null,
    }
  }).reverse()
}

export function EpochHistoryDrawer({ sessionId, open, onClose, triggerRef, bots, isGroupChat, resolveBotAvatar }: EpochHistoryDrawerProps) {
  const { t } = useTranslation()
  const bucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const snapshot = useAppStore((s) => s.snapshots[sessionId])
  const manageContextEpoch = useAppStore((s) => s.manageContextEpoch)
  const fetchEpochCapsule = useAppStore((s) => s.fetchEpochCapsule)
  const expandContextEpochForSeq = useAppStore((s) => s.expandContextEpochForSeq)
  const forkSession = useAppStore((s) => s.forkSession)

  const [query, setQuery] = useState('')
  const [renamingId, setRenamingId] = useState<UuidV7 | null>(null)
  const [renameDraft, setRenameDraft] = useState('')
  const [expandedSummaryId, setExpandedSummaryId] = useState<string | null>(null)
  const [showArchived, setShowArchived] = useState(false)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const jumpedRef = useRef(false)
  const wasOpenRef = useRef(false)

  useEffect(() => () => clearHighlightTimer(), [])

  useEffect(() => {
    if (open) {
      jumpedRef.current = false; wasOpenRef.current = true
      searchInputRef.current?.focus()
      return
    }
    if (wasOpenRef.current) { wasOpenRef.current = false; if (!jumpedRef.current) triggerRef.current?.focus() }
  }, [open, triggerRef])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape' && !renamingId) { e.preventDefault(); e.stopPropagation(); onClose() } }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, renamingId, onClose])

  const entries = useMemo(() => snapshot?.entries ?? [], [snapshot?.entries])
  const windowTokens = snapshot?.context_usage?.window_tokens ?? 0
  const allSegments = useMemo(() => buildSegments(bucket.contextEpochs, entries, windowTokens), [bucket.contextEpochs, entries, windowTokens])
  const visibleSegments = useMemo(() => allSegments.filter((s) => !s.archivedInUi), [allSegments])
  const archivedSegments = useMemo(() => allSegments.filter((s) => s.archivedInUi), [allSegments])

  const trimmedQuery = query.trim().toLowerCase()
  const searchHitsByNo = useMemo(() => {
    const out = new Map<number, SegmentSearchHit[]>()
    if (!trimmedQuery) return out
    for (const seg of allSegments) {
      const hits: SegmentSearchHit[] = []
      for (const entry of entries) {
        if (entry.seq <= seg.startSeq || entry.seq > seg.endSeq) continue
        const text = entry.kind.kind === 'user_message' ? entry.kind.text : entry.kind.kind === 'assistant_message' ? entry.kind.text : ''
        if (!text) continue
        const idx = text.toLowerCase().indexOf(trimmedQuery)
        if (idx < 0) continue
        const start = Math.max(0, idx - 24)
        hits.push({ seq: entry.seq, snippet: text.slice(start, Math.min(text.length, idx + trimmedQuery.length + 36)), matchStart: idx - start, matchLen: trimmedQuery.length })
        if (hits.length >= 2) break
      }
      if (hits.length > 0 || seg.title.toLowerCase().includes(trimmedQuery)) out.set(seg.epochNo, hits)
    }
    return out
  }, [trimmedQuery, allSegments, entries])

  const displayedSegments = useMemo(() => (trimmedQuery ? allSegments.filter((s) => searchHitsByNo.has(s.epochNo)) : visibleSegments), [trimmedQuery, allSegments, searchHitsByNo, visibleSegments])

  if (!open || typeof document === 'undefined') return null

  const jumpToSeq = (targetSeq: SafeU64) => {
    jumpedRef.current = true
    expandContextEpochForSeq(sessionId, targetSeq)
    useAppStore.setState({ highlightedMessageSeq: { sessionId, seq: targetSeq } })
    scheduleHighlightClear(sessionId, targetSeq)
    onClose()
  }
  const commitRename = async (seg: SegmentVm) => {
    const next = renameDraft.trim(); setRenamingId(null)
    if (next && next !== seg.title) {
      for (const id of seg.allIds) await manageContextEpoch(sessionId, id, { kind: 'rename', title: next })
    }
  }
  const toggleArchive = async (seg: SegmentVm, archived: boolean) => {
    for (const id of seg.allIds) await manageContextEpoch(sessionId, id, { kind: 'set_archived_in_ui', archived })
  }
  const toggleSummary = async (seg: SegmentVm) => {
    if (!seg.capsuleId) return
    if (expandedSummaryId === seg.capsuleId) { setExpandedSummaryId(null); return }
    setExpandedSummaryId(seg.capsuleId)
    if (!bucket.capsulesById[seg.capsuleId]) await fetchEpochCapsule(sessionId, seg.capsuleId)
  }

  return createPortal(
    <div data-slot="epoch-history-drawer-backdrop" className="fixed inset-0 z-[85] flex justify-end bg-transparent">
      <div className="flex-1" onClick={onClose} aria-hidden="true" />
      <aside role="dialog" aria-label={t('contextSegment.historyDrawerTitle', { count: allSegments.length })} data-slot="epoch-history-drawer" className="flex h-full w-[340px] max-w-[92vw] flex-col border-l border-line bg-surface shadow-[var(--shadow-overlay)]">
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-line px-3.5 py-2.5">
          <h2 className="min-w-0 truncate text-[13px] font-semibold text-ink">{t('contextSegment.historyDrawerTitle', { count: allSegments.length })}</h2>
          <button type="button" data-epoch-drawer-close aria-label={t('common.close')} onClick={onClose} className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"><X className="size-4" /></button>
        </div>

        <div className="shrink-0 border-b border-line-soft px-3 py-2">
          <div className="flex items-center gap-1.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 ring-1 ring-line-soft focus-within:ring-[var(--accent)]">
            <Search className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
            <input
              ref={searchInputRef}
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (isComposingEvent(e)) return
                if (e.key === 'Enter' && trimmedQuery && displayedSegments.length > 0) {
                  e.preventDefault()
                  const firstSeg = displayedSegments[0]
                  const firstHits = searchHitsByNo.get(firstSeg.epochNo) ?? []
                  const targetSeq =
                    firstHits[0]?.seq ?? firstSeg.firstEntrySeq ?? firstSeg.dividerSeq ?? Math.max(1, firstSeg.startSeq)
                  jumpToSeq(targetSeq)
                }
              }}
              placeholder={t('contextSegment.drawerSearchPlaceholder')}
              aria-label={t('contextSegment.drawerSearchPlaceholder')}
              data-epoch-drawer-search
              className="min-w-0 flex-1 bg-transparent text-[12px] text-ink outline-none placeholder:text-ink-3"
            />
            {query && <button type="button" aria-label={t('contextSegment.clearSearch')} onClick={() => setQuery('')} className="cursor-pointer text-ink-3 hover:text-ink"><X className="size-3" /></button>}
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-3" data-slot="epoch-history-list">
          {trimmedQuery && displayedSegments.length === 0 ? (
            <div className="flex flex-col items-center gap-2 py-8 text-center text-[12px] text-ink-3" data-slot="epoch-search-empty">
              <span>{t('contextSegment.drawerSearchEmpty', { query: query.trim() })}</span>
              <button type="button" data-epoch-clear-search-btn onClick={() => setQuery('')} className="hx-focus cursor-pointer rounded bg-inset px-2.5 py-1 text-[11.5px] font-medium text-ink ring-1 ring-line-soft hover:bg-hover">{t('contextSegment.clearSearch')}</button>
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              {displayedSegments.map((seg) => {
                const hits = searchHitsByNo.get(seg.epochNo) ?? []
                const capsule = seg.capsuleId ? bucket.capsulesById[seg.capsuleId] : null
                const locateSeq = seg.firstEntrySeq ?? seg.dividerSeq ?? Math.max(1, seg.startSeq)
                return (
                  <div key={seg.representativeId} data-epoch-drawer-item={seg.epochNo} className="rounded-[var(--r-card)] bg-inset p-2.5 ring-1 ring-line-soft">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 flex-1 items-center gap-1.5">
                        {seg.isActive && <span className="size-1.5 shrink-0 rounded-full bg-[var(--accent-strong)]" aria-hidden="true" />}
                        {renamingId === seg.representativeId ? (
                          <input autoFocus data-epoch-rename-input value={renameDraft} onChange={(e) => setRenameDraft(e.target.value)} onBlur={() => void commitRename(seg)} onKeyDown={(e) => { if (e.key === 'Enter') void commitRename(seg); if (e.key === 'Escape') { e.stopPropagation(); setRenamingId(null) } }} className="min-w-0 flex-1 rounded bg-surface px-1.5 py-0.5 text-[12px] text-ink ring-1 ring-[var(--accent)] outline-none" />
                        ) : (
                          <span data-epoch-item-title onDoubleClick={() => { setRenamingId(seg.representativeId); setRenameDraft(seg.title) }} className="min-w-0 truncate text-[12.5px] font-medium text-ink">{seg.title}</span>
                        )}
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        {seg.isActive && <span className="rounded bg-surface px-1.5 py-0.5 text-[10px] text-ink-2 ring-1 ring-line-soft">{t('contextSegment.activeBadge')}</span>}
                        <button type="button" data-epoch-rename-btn aria-label={t('contextSegment.renameSegment')} onClick={() => { setRenamingId(seg.representativeId); setRenameDraft(seg.title) }} className="hx-focus cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"><Pencil className="size-3" /></button>
                      </div>
                    </div>

                    <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-[11px] text-ink-3">
                      <span>{t('contextSegment.segmentN', { n: seg.epochNo })}</span>
                      {seg.createdAtMs != null && <span data-epoch-item-time>{fmtTime(seg.createdAtMs)}</span>}
                      <span className="tabular-nums">{t('contextSegment.messageCount', { count: seg.messageCount })}</span>
                      {seg.beforePct != null && seg.afterPct != null ? (
                        <span
                          className="font-mono tabular-nums"
                          title={t('contextSegment.conversationContextTooltip', { window: fmtApprox(windowTokens) })}
                        >
                          {t('contextSegment.conversationContextLabel')} {seg.beforePct}% → {seg.afterPct}%
                        </span>
                      ) : seg.tokensSaved != null ? (
                        <span className="font-mono tabular-nums">
                          {t('contextSegment.savedTokensDeltaOnly', { tokens: fmtApprox(seg.tokensSaved) })}
                        </span>
                      ) : null}
                    </div>

                    {isGroupChat && seg.memberBotIds.length > 0 && (
                      <div className="mt-1.5 flex items-center -space-x-1">
                        {seg.memberBotIds.slice(0, 4).map((bid) => {
                          const b = bots.find((x) => x.bot_id === bid)
                          return b ? <div key={bid} className="size-[18px] overflow-hidden rounded-full ring-1 ring-inset"><BotAvatarWithPresence id={b.bot_id} name={b.display_name} colorToken={b.color_token} customAvatar={resolveBotAvatar(b.bot_id, b.avatar?.hash)} status="idle" variant="list" /></div> : null
                        })}
                      </div>
                    )}

                    {hits.length > 0 && (
                      <div className="mt-2 flex flex-col gap-1 border-t border-line-soft pt-1.5">
                        {hits.map((h) => (
                          <button key={h.seq} type="button" data-epoch-search-hit-seq={h.seq} onClick={() => jumpToSeq(h.seq)} className="hx-focus cursor-pointer rounded bg-surface px-2 py-1 text-left text-[11.5px] text-ink-2 ring-1 ring-line-soft hover:bg-hover">
                            <span>{h.snippet.slice(0, h.matchStart)}</span>
                            <span className="rounded-sm bg-accent-tint px-0.5 text-ink">{h.snippet.slice(h.matchStart, h.matchStart + h.matchLen)}</span>
                            <span>{h.snippet.slice(h.matchStart + h.matchLen)}</span>
                          </button>
                        ))}
                      </div>
                    )}

                    <div className="mt-2 flex flex-wrap items-center gap-1 border-t border-line-soft pt-1.5">
                      <button type="button" data-epoch-jump-btn onClick={() => jumpToSeq(locateSeq)} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"><LocateFixed className="size-3" /><span>{t('contextSegment.jumpToSegment')}</span></button>
                      {seg.capsuleId && <button type="button" data-epoch-drawer-summary-btn onClick={() => void toggleSummary(seg)} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"><span>{t('contextSegment.viewSummary')}</span></button>}
                      <button type="button" data-epoch-fork-btn onClick={() => { void forkSession(sessionId, Math.max(1, seg.endSeq)); onClose() }} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"><GitBranch className="size-3" /><span>{t('contextSegment.forkFromHere')}</span></button>
                      {!seg.isActive && !seg.archivedInUi && <button type="button" data-epoch-archive-btn onClick={() => void toggleArchive(seg, true)} className="hx-focus ml-auto inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-3 hover:bg-hover hover:text-ink"><Archive className="size-3" /><span>{t('contextSegment.archiveSegment')}</span></button>}
                    </div>

                    {seg.capsuleId && expandedSummaryId === seg.capsuleId && (
                      <div className="mt-1.5 rounded bg-surface p-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft">{capsule?.digest?.goal || t('common.loading')}</div>
                    )}
                  </div>
                )
              })}
            </div>
          )}
        </div>

        {archivedSegments.length > 0 && (
          <div className="shrink-0 border-t border-line px-3 py-2" data-slot="epoch-archived-footer">
            <button type="button" data-epoch-archived-toggle onClick={() => setShowArchived((v) => !v)} className="hx-focus flex w-full cursor-pointer items-center justify-between text-[11.5px] font-medium text-ink-2 hover:text-ink">
              <span className="flex items-center gap-1.5">{showArchived ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}<span>{t('contextSegment.archivedCount', { count: archivedSegments.length })}</span></span>
            </button>
            <p className="mt-1 text-[10.5px] text-ink-3">{t('contextSegment.archivedReassurance')}</p>
            {showArchived && (
              <div className="mt-2 flex max-h-36 flex-col gap-1.5 overflow-y-auto">
                {archivedSegments.map((seg) => (
                  <div key={seg.representativeId} data-epoch-archived-item={seg.epochNo} className="flex items-center justify-between gap-2 rounded bg-inset px-2 py-1 text-[11.5px]">
                    <span className="min-w-0 truncate text-ink-2">{seg.title}</span>
                    <button type="button" data-epoch-unarchive-btn onClick={() => void toggleArchive(seg, false)} className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-accent-ink hover:underline"><ArchiveRestore className="size-3" /><span>{t('contextSegment.unarchiveSegment')}</span></button>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </aside>
    </div>,
    document.body,
  )
}
