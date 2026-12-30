// V491-PREAUDIT-UI §6 + §6B Regression Suite (INV-V49-SEC6-01..08):
// Realistic per-item stacked geometry simulator verifying zero-drift virtualized scroll anchor
// locking (zero Virtuoso initialTopMostItemIndex/state-restore deadlock!), immune to increaseViewportBy.top=320 overscan, sub-item tall
// table snapping, B3 scrollToBottom()+small-upward-scroll null anchor, B4a child-before-parent
// restoreRafRef suicide, B4b/c 800ms slow layout & cold eviction 0->30 zeroing, with ChatView
// unmount/remount and SplitChatPane parity.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  SessionId,
  SessionSummary,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import {
  captureVirtualizedTopAnchor,
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  hasRealVirtualizedItemGeometry,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { ChatMessageList, type LiveTurnViewModel } from '@/components/chat/ChatMessageList'
import { SplitChatPane } from '@/components/chat/SplitChatPane'
import { TooltipProvider } from '@/components/ui/tooltip'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const SAFARI_WKWEBVIEW_UA =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

function makeMixedEntries(sid: SessionId, count: number): TimelineEntry[] {
  const out: TimelineEntry[] = []
  for (let i = 1; i <= count; i += 1) {
    out.push({
      session_id: sid,
      seq: i,
      timestamp_ms: 1_700_000_000_000 + i * 1_000,
      kind:
        i % 2 === 1
          ? {
              kind: 'user_message',
              text: `Act ${Math.ceil(i / 2)} user prompt #${i}`,
              attachments: [],
              mentions: [],
              reply_to: null,
            }
          : {
              kind: 'assistant_message',
              turn_id: `turn-sec6-${i}`,
              bot_id: 'bot-sec6',
              attempt_epoch: 1,
              backend_id: 'codex_cli',
              model_id: 'gpt-5-codex',
              text: i === 16 ? `Act 8 detailed comparison table row #${i}` : `Act ${i / 2} assistant reply #${i}`,
              tool_receipts: [],
            },
    })
  }
  return out
}

function makeSummary(sid: SessionId, count: number, title = 'Five-Bot Group'): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title,
    target: { kind: 'group_chat', group_id: 'grp-sec6' },
    workspace: { kind: 'unbound' },
    last_seq: count,
    is_running: false,
    active_cua_state: null,
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_000_000,
    pinned: false,
    archived: false,
    is_instant: false,
    has_needs_you: false,
    permission_mode: 'workspace_auto',
  }
}

function makeSnapshot(sid: SessionId, entries: TimelineEntry[], title = 'Five-Bot Group'): CanonicalSessionSnapshot {
  return {
    summary: makeSummary(sid, entries.length, title),
    from_seq: 0,
    entries,
    head_seq: entries.length > 0 ? entries[entries.length - 1].seq : 0,
    truncated: false,
    active_turns: [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

interface StackedLayoutSim {
  setHeights: (heights: number[]) => void
  setTopPadPx: (px: number) => void
  setFooterHeightPx: (px: number) => void
  setOverrideScrollHeight: (h: number | null) => void
  getItemTopDocY: (index: number) => number
  getItemHeight: (index: number) => number
  triggerResizeObservers: () => void
  restore: () => void
}

function isScrollRegion(el: HTMLElement): boolean {
  const slot = el.getAttribute('data-slot')
  return slot === 'chat-scroll-region' || slot === 'split-chat-scroll-region'
}

/**
 * Per-item stacked geometry simulator for macOS WKWebView + react-virtuoso@4.18.13:
 * Each `[data-index]` gets its exact stacked Y position (`topPadPx + sum(heights[0..idx-1]) - scrollTop`)
 * so `hasRealVirtualizedItemGeometry(region)` is `true`, `increaseViewportBy.top = 320` genuinely
 * overscans 2-3 bubbles above the viewport, and `scrollToIndex({ index, align: 'start', offset })`
 * exercises exact pixel alignment.
 */
function installStackedLayoutSim(opts: {
  viewportHeight?: number
  itemHeights: number[]
  topPadPx?: number
  footerHeightPx?: number
}): StackedLayoutSim {
  const viewportHeight = opts.viewportHeight ?? 600
  let itemHeights = [...opts.itemHeights]
  let topPadPx = opts.topPadPx ?? 24
  let footerHeightPx = opts.footerHeightPx ?? 0
  let overrideScrollHeight: number | null = null

  const uaSpy = vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(SAFARI_WKWEBVIEW_UA)
  const OriginalResizeObserver = globalThis.ResizeObserver
  const origOffsetParentDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetParent')
  const origOffsetHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')
  const origClientHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
  const origScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')
  const origScrollTopDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTop')
  const origGetBoundingClientRect = HTMLElement.prototype.getBoundingClientRect
  const origScrollTo = HTMLElement.prototype.scrollTo
  const origScrollBy = HTMLElement.prototype.scrollBy
  const origGetComputedStyle = window.getComputedStyle

  window.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    const cs = origGetComputedStyle.call(window, el, pseudo)
    return new Proxy(cs, {
      get(target, prop, receiver) {
        const val = Reflect.get(target, prop, receiver)
        if ((prop === 'rowGap' || prop === 'columnGap') && (val === '' || val === undefined)) {
          return 'normal'
        }
        return typeof val === 'function' ? val.bind(target) : val
      },
    })
  }) as typeof window.getComputedStyle

  const scrollTopByEl = new WeakMap<HTMLElement, number>()
  const instances = new Set<{ cb: ResizeObserverCallback; targets: Set<Element> }>()

  const getItemHeight = (idx: number): number => itemHeights[idx] ?? 100

  const getItemTopDocY = (idx: number): number => {
    let y = topPadPx
    for (let i = 0; i < idx; i += 1) {
      y += getItemHeight(i)
    }
    return y
  }

  const computeTotalHeight = (): number => {
    let total = topPadPx + footerHeightPx
    for (let i = 0; i < itemHeights.length; i += 1) {
      total += itemHeights[i]
    }
    return total
  }

  const resolveScrollHeight = (el: HTMLElement): number => {
    if (isScrollRegion(el)) {
      if (overrideScrollHeight !== null) return overrideScrollHeight
      const listEl = el.querySelector<HTMLElement>('[data-slot="chat-message-list"]')
      if (listEl?.getAttribute('data-virtualized') === 'true') {
        const virtScroller = el.querySelector<HTMLElement>('[data-virtuoso-scroller]')
        const parsed = virtScroller ? Number.parseFloat(virtScroller.style.height || '') : Number.NaN
        if (Number.isFinite(parsed) && parsed > 0) return topPadPx + parsed
        return computeTotalHeight()
      }
      const totalItems = Number(listEl?.getAttribute('data-total-items') ?? '0')
      return totalItems > 0 ? Math.max(800, totalItems * 110) : 0
    }
    const h = Number.parseFloat(el.style.height || '')
    return Number.isFinite(h) && h > 0 ? h : 0
  }

  /**
   * Computes real browser Y coordinate of a mounted `[data-index]` element:
   * `topPadPx + parseFloat(itemList.style.paddingTop) + sum(preceding mounted sibling heights)`.
   */
  const computeMountedItemDocY = (region: HTMLElement, indexHost: HTMLElement): number => {
    const itemList = region.querySelector<HTMLElement>('[data-testid="virtuoso-item-list"]')
    const paddingTop = itemList ? Number.parseFloat(itemList.style.paddingTop || '0') || 0 : 0
    let y = topPadPx + paddingTop
    const siblings = itemList ? itemList.querySelectorAll<HTMLElement>('[data-index]') : []
    for (let i = 0; i < siblings.length; i += 1) {
      const sib = siblings[i]
      if (sib === indexHost) return y
      y += getItemHeight(Number(sib.getAttribute('data-index')))
    }
    return getItemTopDocY(Number(indexHost.getAttribute('data-index')))
  }

  const clampScrollTop = (el: HTMLElement, next: number): number => {
    const maxTop = Math.max(0, resolveScrollHeight(el) - viewportHeight)
    return Math.max(0, Math.min(maxTop, next))
  }

  const fireRecord = (rec: { cb: ResizeObserverCallback; targets: Set<Element> }) => {
    const entries: ResizeObserverEntry[] = Array.from(rec.targets).map((target) => {
      const rect = target.getBoundingClientRect()
      return {
        target,
        contentRect: rect,
        borderBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
        contentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
        devicePixelContentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
      } as ResizeObserverEntry
    })
    if (entries.length > 0) {
      rec.cb(entries, {} as ResizeObserver)
    }
  }

  class SimResizeObserver implements ResizeObserver {
    private readonly record: { cb: ResizeObserverCallback; targets: Set<Element> }

    constructor(cb: ResizeObserverCallback) {
      this.record = { cb, targets: new Set() }
      instances.add(this.record)
    }

    observe(target: Element): void {
      this.record.targets.add(target)
    }

    unobserve(target: Element): void {
      this.record.targets.delete(target)
    }

    disconnect(): void {
      this.record.targets.clear()
      instances.delete(this.record)
    }
  }

  Object.defineProperty(globalThis, 'ResizeObserver', {
    value: SimResizeObserver,
    configurable: true,
    writable: true,
  })

  Object.defineProperty(HTMLElement.prototype, 'offsetParent', {
    configurable: true,
    get(this: HTMLElement) {
      return this.parentElement ?? document.body
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (isScrollRegion(this)) return viewportHeight
      if (this.hasAttribute('data-index')) {
        return getItemHeight(Number(this.getAttribute('data-index')))
      }
      if (this.getAttribute('data-slot') === 'live-turn-row') {
        return footerHeightPx
      }
      const h = Number.parseFloat(this.style.height || '')
      if (Number.isFinite(h) && h > 0) return h
      return origOffsetHeightDesc?.get ? Number(origOffsetHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (isScrollRegion(this)) return viewportHeight
      return origClientHeightDesc?.get ? Number(origClientHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement) {
      if (isScrollRegion(this)) return resolveScrollHeight(this)
      return origScrollHeightDesc?.get ? Number(origScrollHeightDesc.get.call(this)) : 0
    },
  })

  Object.defineProperty(HTMLElement.prototype, 'scrollTop', {
    configurable: true,
    get(this: HTMLElement) {
      if (isScrollRegion(this)) return scrollTopByEl.get(this) ?? 0
      return origScrollTopDesc?.get ? Number(origScrollTopDesc.get.call(this)) : 0
    },
    set(this: HTMLElement, next: number) {
      if (isScrollRegion(this)) {
        scrollTopByEl.set(this, clampScrollTop(this, Number(next)))
        return
      }
      origScrollTopDesc?.set?.call(this, next)
    },
  })

  HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect(this: HTMLElement): DOMRect {
    if (isScrollRegion(this)) {
      return {
        x: 0,
        y: 0,
        top: 0,
        left: 0,
        width: 800,
        height: viewportHeight,
        right: 800,
        bottom: viewportHeight,
        toJSON: () => ({}),
      } as DOMRect
    }
    const region = this.closest<HTMLElement>('[data-slot="chat-scroll-region"], [data-slot="split-chat-scroll-region"]')
    if (region) {
      const scrollTop = scrollTopByEl.get(region) ?? 0
      const indexHost = this.hasAttribute('data-index') ? this : this.closest<HTMLElement>('[data-index]')
      if (indexHost) {
        const idx = Number(indexHost.getAttribute('data-index'))
        const h = getItemHeight(idx)
        const top = computeMountedItemDocY(region, indexHost) - scrollTop
        return {
          x: 20,
          y: top,
          top,
          left: 20,
          width: 760,
          height: h,
          right: 780,
          bottom: top + h,
          toJSON: () => ({}),
        } as DOMRect
      }
      if (this.hasAttribute('data-virtuoso-scroller') || this.getAttribute('data-viewport-type') === 'window') {
        const h = resolveScrollHeight(region)
        const top = topPadPx - scrollTop
        return {
          x: 0,
          y: top,
          top,
          left: 0,
          width: 800,
          height: h,
          right: 800,
          bottom: top + h,
          toJSON: () => ({}),
        } as DOMRect
      }
      return {
        x: 0,
        y: -scrollTop,
        top: -scrollTop,
        left: 0,
        width: 800,
        height: 100,
        right: 800,
        bottom: 100 - scrollTop,
        toJSON: () => ({}),
      } as DOMRect
    }
    return origGetBoundingClientRect.call(this)
  }

  HTMLElement.prototype.scrollTo = function scrollTo(
    this: HTMLElement,
    arg?: ScrollToOptions | number,
    y?: number,
  ): void {
    if (isScrollRegion(this)) {
      const prev = scrollTopByEl.get(this) ?? 0
      const targetTop = typeof arg === 'number' ? (y ?? 0) : (arg?.top ?? prev)
      const next = clampScrollTop(this, targetTop)
      scrollTopByEl.set(this, next)
      if (next !== prev) {
        this.dispatchEvent(new Event('scroll', { bubbles: true }))
      }
      return
    }
    if (typeof origScrollTo === 'function') {
      if (typeof arg === 'number') {
        origScrollTo.call(this, arg, y ?? 0)
      } else {
        ;(origScrollTo as (this: HTMLElement, options?: ScrollToOptions) => void).call(this, arg)
      }
    }
  } as typeof HTMLElement.prototype.scrollTo

  HTMLElement.prototype.scrollBy = function scrollBy(
    this: HTMLElement,
    arg?: ScrollToOptions | number,
    y?: number,
  ): void {
    if (isScrollRegion(this)) {
      const prev = scrollTopByEl.get(this) ?? 0
      const delta = typeof arg === 'number' ? (y ?? 0) : (arg?.top ?? 0)
      this.scrollTo({ top: prev + delta, behavior: 'auto' })
      return
    }
    if (typeof origScrollBy === 'function') {
      if (typeof arg === 'number') {
        origScrollBy.call(this, arg, y ?? 0)
      } else {
        ;(origScrollBy as (this: HTMLElement, options?: ScrollToOptions) => void).call(this, arg)
      }
    }
  } as typeof HTMLElement.prototype.scrollBy

  return {
    setHeights: (heights) => {
      itemHeights = [...heights]
    },
    setTopPadPx: (px) => {
      topPadPx = px
    },
    setFooterHeightPx: (px) => {
      footerHeightPx = px
    },
    setOverrideScrollHeight: (h) => {
      overrideScrollHeight = h
    },
    getItemTopDocY,
    getItemHeight,
    triggerResizeObservers: () => {
      for (const rec of instances) fireRecord(rec)
    },
    restore: () => {
      uaSpy.mockRestore()
      Object.defineProperty(globalThis, 'ResizeObserver', {
        value: OriginalResizeObserver,
        configurable: true,
        writable: true,
      })
      if (origOffsetParentDesc) Object.defineProperty(HTMLElement.prototype, 'offsetParent', origOffsetParentDesc)
      else delete (HTMLElement.prototype as { offsetParent?: unknown }).offsetParent
      if (origOffsetHeightDesc) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeightDesc)
      if (origClientHeightDesc) Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeightDesc)
      if (origScrollHeightDesc) Object.defineProperty(HTMLElement.prototype, 'scrollHeight', origScrollHeightDesc)
      if (origScrollTopDesc) Object.defineProperty(HTMLElement.prototype, 'scrollTop', origScrollTopDesc)
      HTMLElement.prototype.getBoundingClientRect = origGetBoundingClientRect
      HTMLElement.prototype.scrollTo = origScrollTo
      HTMLElement.prototype.scrollBy = origScrollBy
      window.getComputedStyle = origGetComputedStyle
    },
  }
}

async function flushStacked(sim: StackedLayoutSim, cycles = 3): Promise<void> {
  for (let i = 0; i < cycles; i += 1) {
    await act(async () => {
      sim.triggerResizeObservers()
      await Promise.resolve()
      await new Promise((resolve) => setTimeout(resolve, 25))
    })
  }
}

function makeMixed30Heights(): number[] {
  // 30 items: mixed short bubbles (88-116px) + Act 8 tall 420px table at index 15 (seq 16)
  return Array.from({ length: 30 }, (_, idx) => {
    if (idx === 15) return 420
    return idx % 2 === 0 ? 88 : 112
  })
}

function VirtualizedPane({
  sid,
  entries,
  liveTurn,
}: {
  sid: SessionId
  entries: TimelineEntry[]
  liveTurn?: LiveTurnViewModel
}) {
  const { scrollRef, isAtBottom, showScrollButton, hasNewContent, onScroll, onWheel, scrollToBottom } =
    useStickToBottom([entries.length, liveTurn?.text?.length ?? 0], 48, sid)
  return (
    <div
      ref={scrollRef}
      data-slot="chat-scroll-region"
      data-session-id={sid}
      data-is-at-bottom={String(isAtBottom)}
      data-show-pill={String(showScrollButton)}
      data-has-new-content={String(hasNewContent)}
      onScroll={onScroll}
      onWheel={onWheel}
      style={{ height: '600px', overflowY: 'auto' }}
    >
      <button type="button" data-test-scroll-bottom onClick={scrollToBottom} />
      <ChatMessageList
        entries={entries}
        liveTurn={liveTurn}
        sessionId={sid}
        isGroupChat={true}
        bots={[]}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
        hostIsAtBottom={isAtBottom}
      />
    </div>
  )
}

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  vi.useRealTimers()
  vi.restoreAllMocks()
  clearSessionScrollAnchors()
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(demo)
  })
})

describe('V491-PREAUDIT-UI §6 + §6B (INV-V49-SEC6-01..08): Zero-drift virtualized anchor locking', () => {
  it('INV-V49-SEC6-01: 30 mixed short bubbles + 420px Act 8 table survive 3 consecutive L->S->L round-trips with <= 2px drift and Act 8 table remains in viewport', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidL = 'sess-sec6-01-long'
    const sidS = 'sess-sec6-01-short'
    const entriesL = makeMixedEntries(sidL, 30)
    const entriesS = makeMixedEntries(sidS, 6)

    try {
      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} />)
      await flushStacked(sim)

      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(hasRealVirtualizedItemGeometry(region)).toBe(true)

      // Scroll to Act 7 reply (index 14, seq 15) right above Act 8 420px table (index 15, seq 16)
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -80, bubbles: true }))
        region.scrollTop = sim.getItemTopDocY(14) + 18
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)

      // Align cleanly onto index 14 with -18px offset once mounted
      const idx14Before = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(idx14Before).not.toBeNull()
      await act(async () => {
        const delta = idx14Before.getBoundingClientRect().top - -18
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -20, bubbles: true }))
        region.scrollTop = Math.max(0, region.scrollTop + delta)
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)

      const captured = captureVirtualizedTopAnchor(region)!
      expect(captured).not.toBeNull()
      expect(captured.topIndex).toBe(14)
      expect(captured.topSeq).toBe(15)
      expect(Math.abs(captured.topSeqOffsetPx - -18)).toBeLessThanOrEqual(2)
      const baselineOffsetPx = captured.topSeqOffsetPx

      // Verify Act 8 table (index 15) is currently inside viewport [0, 600]
      const act8Before = el.querySelector<HTMLElement>('[data-index="15"]')!.getBoundingClientRect()
      expect(act8Before.top).toBeLessThan(600)
      expect(act8Before.bottom).toBeGreaterThan(0)

      // Perform 3 consecutive L -> S -> L round-trips
      for (let round = 1; round <= 3; round += 1) {
        await act(async () => {
          root!.render(
            <TooltipProvider delayDuration={0}>
              <VirtualizedPane sid={sidS} entries={entriesS} />
            </TooltipProvider>,
          )
        })
        await flushStacked(sim, 2)

        await act(async () => {
          root!.render(
            <TooltipProvider delayDuration={0}>
              <VirtualizedPane sid={sidL} entries={entriesL} />
            </TooltipProvider>,
          )
        })
        await flushStacked(sim, 4)

        expect(region.getAttribute('data-is-at-bottom'), `round ${round} isAtBottom`).toBe('false')
        const idx14After = el.querySelector<HTMLElement>('[data-index="14"]')!
        expect(idx14After, `round ${round} Act 7 item 14 must be mounted`).not.toBeNull()
        const actualOffsetPx = Math.round(idx14After.getBoundingClientRect().top)
        expect(
          Math.abs(actualOffsetPx - baselineOffsetPx),
          `round ${round} anchor drift (got ${actualOffsetPx}, expected ${baselineOffsetPx})`,
        ).toBeLessThanOrEqual(2)

        const act8After = el.querySelector<HTMLElement>('[data-index="15"]')
        expect(act8After, `round ${round} Act 8 table must stay mounted`).not.toBeNull()
        const act8Rect = act8After!.getBoundingClientRect()
        expect(act8Rect.top, `round ${round} Act 8 table top inside viewport`).toBeLessThan(600)
        expect(act8Rect.bottom, `round ${round} Act 8 table bottom inside viewport`).toBeGreaterThan(0)
      }
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-02: 420px table scrolled 190px mid-item (offset=+190) has zero top-snapping and item 0 pt-6 (offset=-24) has zero skip', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidL = 'sess-sec6-02-long'
    const sidS = 'sess-sec6-02-short'
    const entriesL = makeMixedEntries(sidL, 30)
    const entriesS = makeMixedEntries(sidS, 6)

    try {
      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} />)
      await flushStacked(sim)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!

      // Part A: Scroll 190px INTO the 420px Act 8 table (index 15) -> topSeqOffsetPx = -190 -> restore offset = +190
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -60, bubbles: true }))
        region.scrollTop = sim.getItemTopDocY(15) + 190
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)
      const tableBefore = el.querySelector<HTMLElement>('[data-index="15"]')!
      expect(tableBefore).not.toBeNull()
      await act(async () => {
        const delta = tableBefore.getBoundingClientRect().top - -190
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -20, bubbles: true }))
        region.scrollTop = Math.max(0, region.scrollTop + delta)
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)

      const savedMid = getSessionScrollAnchor(sidL)!
      expect(savedMid.topIndex).toBe(15)
      expect(savedMid.topSeq).toBe(16)
      expect(Math.abs((savedMid.topSeqOffsetPx ?? 0) - -190)).toBeLessThanOrEqual(2)

      // L -> S -> L
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 2)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 4)

      // Zero top-snapping: table stays scrolled 190px mid-item (NOT snapped back to top=0!)
      const tableRect = el.querySelector<HTMLElement>('[data-index="15"]')!.getBoundingClientRect()
      expect(Math.abs(tableRect.top - -190)).toBeLessThanOrEqual(2)

      // Part B: Item 0 with topPadPx = 24 (pt-6) -> scrollTop = 0 -> topSeqOffsetPx = +24 -> restore offset = -24
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -200, bubbles: true }))
        region.scrollTop = 0
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)

      const savedTop0 = getSessionScrollAnchor(sidL)!
      expect(savedTop0.topIndex).toBe(0)
      expect(savedTop0.topSeq).toBe(1)
      expect(savedTop0.topSeqOffsetPx).toBe(24)

      // L -> S -> L
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 2)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 4)

      // Zero skip of pt-6: scrollTop remains 0 (NOT jumped to +24!)
      expect(Math.abs(region.scrollTop - 0)).toBeLessThanOrEqual(2)
      const item0Rect = el.querySelector<HTMLElement>('[data-index="0"]')!.getBoundingClientRect()
      expect(Math.abs(item0Rect.top - 24)).toBeLessThanOrEqual(2)
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-03: §6B streaming round 14 single return lands accurately on Act 7/8 (never Act 1 or bottom) and keeps jump-to-bottom pill visible', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({
      viewportHeight: 600,
      itemHeights: heights,
      topPadPx: 24,
      footerHeightPx: 140,
    })
    const sidL = 'sess-sec6-03-streaming'
    const sidOther = 'sess-sec6-03-other'
    const entriesL = makeMixedEntries(sidL, 30)
    const entriesOther = makeMixedEntries(sidOther, 6)
    const liveTurn14: LiveTurnViewModel = {
      turn_id: 'turn-round-14',
      attempt_epoch: 1,
      bot_id: 'bot-sec6',
      backend_id: 'codex_cli',
      model_id: 'gpt-5-codex',
      reasoning: 'Synthesizing round 14',
      reasoning_elapsed_ms: 1200,
      live_tok_per_sec: 42,
      tool_receipts: [],
      text: 'Streaming round 14 output...',
    }

    try {
      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} liveTurn={liveTurn14} />)
      await flushStacked(sim)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!

      // Scroll up to Act 7/8 while round 14 is actively streaming in Footer
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -120, bubbles: true }))
        region.scrollTop = sim.getItemTopDocY(14)
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)
      const act7Before = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(act7Before).not.toBeNull()
      const act7ExpectedOffset = Math.round(act7Before.getBoundingClientRect().top)
      expect(region.getAttribute('data-show-pill')).toBe('true')

      // Switch away via UnifiedThreads -> return in single hop while streaming continues & grows
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidOther} entries={entriesOther} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 2)

      sim.setFooterHeightPx(260)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane
              sid={sidL}
              entries={entriesL}
              liveTurn={{ ...liveTurn14, text: 'Streaming round 14 output... more tokens arriving!' }}
            />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 4)

      // Landed accurately on Act 7/8 (never scrollTop=0 Act 1, never bottom) and pill remains visible
      const act7After = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(act7After).not.toBeNull()
      expect(Math.abs(Math.round(act7After.getBoundingClientRect().top) - act7ExpectedOffset)).toBeLessThanOrEqual(2)
      expect(region.scrollTop).toBeGreaterThan(500)
      expect(region.scrollTop).toBeLessThan(region.scrollHeight - 600 - 48)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(region.getAttribute('data-show-pill')).toBe('true')
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-04: scrollToBottom() followed by small upward scroll (0 rangeChanged) immediately locks anchor with zero reset to 0 on return', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidL = 'sess-sec6-04-long'
    const sidS = 'sess-sec6-04-short'
    const entriesL = makeMixedEntries(sidL, 30)
    const entriesS = makeMixedEntries(sidS, 5)

    try {
      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} />)
      await flushStacked(sim)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!

      // Click scrollToBottom() -> clears topIndex / topSeq / topSeqOffsetPx to null
      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-test-scroll-bottom]')!.click()
      })
      expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(true)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBeNull()
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBeNull()

      // Small upward scroll (-90px, well within 320px overscan so 0 new rangeChanged!)
      const smallUpTop = Math.max(0, region.scrollTop - 90)
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -90, bubbles: true }))
        region.scrollTop = smallUpTop
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
      })

      // Anchor MUST be locked immediately (NOT null!)
      const locked = getSessionScrollAnchor(sidL)!
      expect(locked.isAtBottom).toBe(false)
      expect(locked.topIndex).not.toBeNull()
      expect(locked.topSeq).not.toBeNull()
      expect(locked.topSeqOffsetPx).not.toBeUndefined()

      // Round-trip L -> S -> L -> zero reset to 0!
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidS} entries={entriesS} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 2)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidL} entries={entriesL} />
          </TooltipProvider>,
        )
      })
      await flushStacked(sim, 4)

      expect(region.scrollTop).toBeGreaterThan(0)
      const restoredLockedEl = el.querySelector<HTMLElement>(`[data-index="${locked.topIndex}"]`)!
      expect(restoredLockedEl).not.toBeNull()
      expect(
        Math.abs(Math.round(restoredLockedEl.getBoundingClientRect().top) - (locked.topSeqOffsetPx ?? 0)),
      ).toBeLessThanOrEqual(2)
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-05: topIndex and topSeq both null with scrollTop > 0 restores via defensive scrollTop fallback with zero reset to 0', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidL = 'sess-sec6-05-fallback'
    const entriesL = makeMixedEntries(sidL, 30)

    try {
      recordSessionScrollAnchor(sidL, {
        scrollTop: 1520,
        isAtBottom: false,
        topIndex: null,
        topSeq: null,
        topSeqOffsetPx: null,
      })

      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} />)
      await flushStacked(sim, 4)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!

      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(Math.abs(region.scrollTop - 1520)).toBeLessThanOrEqual(2)
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-06: child-before-parent rangeChanged(0) is actively rescheduled by ChatMessageList useLayoutEffect (immune to B4a restoreRafRef cancel)', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidL = 'sess-sec6-06-b4a'
    const entriesL = makeMixedEntries(sidL, 30)

    try {
      const targetTop = sim.getItemTopDocY(14)
      recordSessionScrollAnchor(sidL, {
        scrollTop: targetTop,
        isAtBottom: false,
        topIndex: 14,
        topSeq: 15,
        topSeqOffsetPx: 0,
      })

      // Mount with ResizeObserver firing immediately during mount so child Virtuoso emits
      // rangeChanged({ startIndex: 0, ... }) BEFORE parent useLayoutEffect clears & re-arms.
      const el = await mountNode(<VirtualizedPane sid={sidL} entries={entriesL} />)
      // Do NOT trigger any extra synthetic rangeChanged; let the useLayoutEffect-scheduled tick run!
      await flushStacked(sim, 4)

      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      const idx14El = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(idx14El).not.toBeNull()
      expect(Math.abs(Math.round(idx14El.getBoundingClientRect().top) - 0)).toBeLessThanOrEqual(2)
      expect(getSessionScrollAnchor(sidL)?.topIndex).toBe(14)
      expect(getSessionScrollAnchor(sidL)?.topSeq).toBe(15)
    } finally {
      sim.restore()
    }
  })

  it('INV-V49-SEC6-07: cold eviction 0->30 + 800ms slow layout has zero reset to 0 and user wheel cancels restore in 0ms', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidCold = 'sess-sec6-07-cold'
    const entriesCold = makeMixedEntries(sidCold, 30)

    try {
      vi.useFakeTimers()
      const targetTop = sim.getItemTopDocY(15) + 80
      recordSessionScrollAnchor(sidCold, {
        scrollTop: targetTop,
        isAtBottom: false,
        topIndex: 15,
        topSeq: 16,
        topSeqOffsetPx: -80,
      })

      // Step 1: Cold-evicted session renders with 0 entries (empty container, scrollHeight = 0)
      sim.setOverrideScrollHeight(0)
      const el = await mountNode(<VirtualizedPane sid={sidCold} entries={[]} />)
      const region = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      expect(getSessionScrollAnchor(sidCold)?.scrollTop).toBe(targetTop)

      // Step 2: Entries arrive (0 -> 30) while layout stays stalled at 0px for 800ms (> old 650ms timeout!)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidCold} entries={entriesCold} />
          </TooltipProvider>,
        )
      })
      await act(async () => {
        vi.advanceTimersByTime(800)
      })
      // Still guarded within 1500ms budget -> anchor NOT zeroed!
      expect(getSessionScrollAnchor(sidCold)?.topIndex).toBe(15)
      expect(getSessionScrollAnchor(sidCold)?.topSeq).toBe(16)

      // Step 3: Layout finishes at t=800ms -> restores accurately to Act 8 + 80px
      sim.setOverrideScrollHeight(null)
      for (let i = 0; i < 6; i += 1) {
        await act(async () => {
          sim.triggerResizeObservers()
          await Promise.resolve()
          vi.advanceTimersByTime(32)
        })
      }
      expect(region.getAttribute('data-is-at-bottom')).toBe('false')
      const idx15Cold = el.querySelector<HTMLElement>('[data-index="15"]')!
      expect(idx15Cold).not.toBeNull()
      expect(Math.abs(Math.round(idx15Cold.getBoundingClientRect().top) - -80)).toBeLessThanOrEqual(2)

      // Step 4: User wheel cancels restore in 0ms on next cold hydration
      const sidCancel = 'sess-sec6-07-cancel'
      const entriesCancel = makeMixedEntries(sidCancel, 30)
      recordSessionScrollAnchor(sidCancel, {
        scrollTop: targetTop,
        isAtBottom: false,
        topIndex: 15,
        topSeq: 16,
        topSeqOffsetPx: -80,
      })
      sim.setOverrideScrollHeight(0)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <VirtualizedPane sid={sidCancel} entries={entriesCancel} />
          </TooltipProvider>,
        )
      })
      sim.setOverrideScrollHeight(null)
      await act(async () => {
        sim.triggerResizeObservers()
      })
      // User immediately wheels & scrolls to 320px -> cancels restore in 0ms
      await act(async () => {
        region.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }))
        region.scrollTop = 320
        region.dispatchEvent(new Event('scroll', { bubbles: true }))
        vi.advanceTimersByTime(200)
      })
      expect(region.scrollTop).toBe(320)
      expect(getSessionScrollAnchor(sidCancel)?.scrollTop).toBe(320)
    } finally {
      vi.useRealTimers()
      sim.restore()
    }
  })

  it('INV-V49-SEC6-08: increaseViewportBy.top=320 converges in <= 2 ticks across 3 bubbles, and preserves ChatView unmount/remount & SplitChatPane parity', async () => {
    const heights = makeMixed30Heights()
    const sim = installStackedLayoutSim({ viewportHeight: 600, itemHeights: heights, topPadPx: 24 })
    const sidMain = 'sess-sec6-08-main'
    const sidSplit = 'sess-sec6-08-split'
    const entriesMain = makeMixedEntries(sidMain, 30)
    const entriesSplit = makeMixedEntries(sidSplit, 30)

    try {
      // Part A: ChatView unmount/remount with 320px overscan (spans 3 short bubbles above index 14)
      const el = await mountNode(<VirtualizedPane sid={sidMain} entries={entriesMain} />)
      await flushStacked(sim)
      const region1 = el.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!
      await act(async () => {
        region1.dispatchEvent(new WheelEvent('wheel', { deltaY: -60, bubbles: true }))
        region1.scrollTop = sim.getItemTopDocY(14) + 12
        region1.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)
      const idx14Main = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(idx14Main).not.toBeNull()
      await act(async () => {
        const delta = idx14Main.getBoundingClientRect().top - -12
        region1.dispatchEvent(new WheelEvent('wheel', { deltaY: -10, bubbles: true }))
        region1.scrollTop = Math.max(0, region1.scrollTop + delta)
        region1.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)
      const savedMainOffset = getSessionScrollAnchor(sidMain)?.topSeqOffsetPx ?? 0
      expect(Math.abs(savedMainOffset - -12)).toBeLessThanOrEqual(2)

      // Full unmount (e.g. switch to Usage view) then remount
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <div data-usage-placeholder />
          </TooltipProvider>,
        )
      })
      expect(el.querySelector('[data-slot="chat-message-list"]')).toBeNull()

      // Track scrollTo invocations on remount to verify <= 2 convergence ticks
      let scrollToCalls = 0
      const origScrollTo = HTMLElement.prototype.scrollTo
      HTMLElement.prototype.scrollTo = function wrappedScrollTo(
        this: HTMLElement,
        arg?: ScrollToOptions | number,
        y?: number,
      ): void {
        if (isScrollRegion(this)) scrollToCalls += 1
        return (origScrollTo as (this: HTMLElement, a?: ScrollToOptions | number, b?: number) => void).call(
          this,
          arg,
          y,
        )
      } as typeof HTMLElement.prototype.scrollTo

      try {
        await act(async () => {
          root!.render(
            <TooltipProvider delayDuration={0}>
              <VirtualizedPane sid={sidMain} entries={entriesMain} />
            </TooltipProvider>,
          )
        })
        await flushStacked(sim, 4)
      } finally {
        HTMLElement.prototype.scrollTo = origScrollTo
      }

      const idx14Remount = el.querySelector<HTMLElement>('[data-index="14"]')!
      expect(idx14Remount).not.toBeNull()
      expect(Math.abs(Math.round(idx14Remount.getBoundingClientRect().top) - savedMainOffset)).toBeLessThanOrEqual(2)
      expect(scrollToCalls).toBeLessThanOrEqual(2)
      expect(getSessionScrollAnchor(sidMain)?.topIndex).toBe(14)
      expect(getSessionScrollAnchor(sidMain)?.topSeq).toBe(15)

      // Part B: SplitChatPane standalone scroll parity (no useStickToBottom host)
      await act(async () => {
        useAppStore.setState({
          sessions: [makeSummary(sidSplit, 30, 'Split Five-Bot')],
          snapshots: { [sidSplit]: makeSnapshot(sidSplit, entriesSplit, 'Split Five-Bot') },
        })
      })
      const splitEl = await mountNode(
        <SplitChatPane
          paneIndex={1}
          sessionId={sidSplit}
          focused={true}
          onFocus={() => {}}
          onSelectSession={() => {}}
          onPromotePrimary={() => {}}
          onClose={() => {}}
        />,
      )
      await flushStacked(sim)
      const splitRegion1 = splitEl.querySelector<HTMLElement>('[data-slot="split-chat-scroll-region"]')!
      await act(async () => {
        splitRegion1.dispatchEvent(new WheelEvent('wheel', { deltaY: -80, bubbles: true }))
        splitRegion1.scrollTop = sim.getItemTopDocY(15) + 95
        splitRegion1.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)
      const splitIdx15Before = splitEl.querySelector<HTMLElement>('[data-index="15"]')!
      expect(splitIdx15Before).not.toBeNull()
      await act(async () => {
        const delta = splitIdx15Before.getBoundingClientRect().top - -95
        splitRegion1.dispatchEvent(new WheelEvent('wheel', { deltaY: -10, bubbles: true }))
        splitRegion1.scrollTop = Math.max(0, splitRegion1.scrollTop + delta)
        splitRegion1.dispatchEvent(new Event('scroll', { bubbles: true }))
      })
      await flushStacked(sim)

      const savedSplitOffset = getSessionScrollAnchor(sidSplit)?.topSeqOffsetPx ?? 0
      expect(getSessionScrollAnchor(sidSplit)?.topIndex).toBe(15)
      expect(getSessionScrollAnchor(sidSplit)?.topSeq).toBe(16)
      expect(Math.abs(savedSplitOffset - -95)).toBeLessThanOrEqual(2)

      // Unmount & remount SplitChatPane -> restores exact sub-item offset with <= 2px drift
      const splitEl2 = await mountNode(
        <SplitChatPane
          paneIndex={1}
          sessionId={sidSplit}
          focused={true}
          onFocus={() => {}}
          onSelectSession={() => {}}
          onPromotePrimary={() => {}}
          onClose={() => {}}
        />,
      )
      await flushStacked(sim, 4)
      const splitIdx15After = splitEl2.querySelector<HTMLElement>('[data-index="15"]')!
      expect(splitIdx15After).not.toBeNull()
      expect(Math.abs(Math.round(splitIdx15After.getBoundingClientRect().top) - savedSplitOffset)).toBeLessThanOrEqual(2)
    } finally {
      sim.restore()
    }
  })
})
