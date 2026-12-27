// V38-DELTA-UI-INLINE-FIX Regression Suite
// Covers:
// 1. INV-V38-D07 / INV-V38-D08: Inline HTML/SVG Preview (streaming guard, dual-source dedup,
//    MAX_ACTIVE_INLINE_FRAMES=3 LRU pool + revokeArtifactPreview, workbench/collapse release,
//    height bounds [140, 460] + 80ms debounce + 6px deadband, source toggle height stability, dark bare-SVG canvas)
// 2. INV-V38-D10: 3b Collapse Scroll Blank-Space Clamping (unconditional out-of-bounds clamp,
//    user-scrolled-up preservation when in bounds, ResizeObserver shrinkage & liveTurn->null edge)
// 3. INV-V38-D09(UI): 3a ACP Global Ceiling Sync & Honest Effective Shield
// 4. INV-V38-D11(UI): 3c Stop::Truncated Honest Error Card + 1-Click Continuation
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, useEffect, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { TimelineEntry, ToolReceiptSummary } from '@hexagon/protocol-ts'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import {
  INLINE_ARTIFACT_HEIGHT_BOUNDS,
  inlineArtifactPool,
  MAX_ACTIVE_INLINE_FRAMES,
  resetInlineArtifactPoolForTest,
} from '@/components/artifacts/inlineArtifactPool'
import * as artifactCsp from '@/components/artifacts/artifactCsp'
import { ChatMessageItem, LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatMessageList, CHAT_VIRTUALIZE_THRESHOLD } from '@/components/chat/ChatMessageList'
import { PermissionShieldControl } from '@/components/chat/ChatComposerExtras'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { useStickToBottom } from '@/hooks/useStickToBottom'
import { parseStructuredChatError } from '@/lib/formatProtocolError'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

type IoCallback = (entries: IntersectionObserverEntry[], observer: IntersectionObserver) => void
const ioInstances: Array<{
  elements: Set<Element>
  cb: IoCallback
  trigger: (el: Element, isIntersecting: boolean) => void
}> = []

class MockIntersectionObserver implements IntersectionObserver {
  readonly root = null
  readonly rootMargin = '200px 0px'
  readonly scrollMargin = '0px'
  readonly thresholds = [0]
  private readonly record: (typeof ioInstances)[number]

  constructor(cb: IoCallback) {
    this.record = {
      elements: new Set<Element>(),
      cb,
      trigger: (el, isIntersecting) => {
        cb([{ target: el, isIntersecting } as IntersectionObserverEntry], this)
      },
    }
    ioInstances.push(this.record)
  }

  observe(el: Element) {
    this.record.elements.add(el)
  }
  unobserve(el: Element) {
    this.record.elements.delete(el)
  }
  disconnect() {
    this.record.elements.clear()
  }
  takeRecords(): IntersectionObserverEntry[] {
    return []
  }
}

function triggerIntersection(el: Element, isIntersecting: boolean) {
  for (const inst of ioInstances) {
    if (inst.elements.has(el)) {
      inst.trigger(el, isIntersecting)
    }
  }
}

async function mountNode(node: ReactNode) {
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

async function flushMicrotasks() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })
}

const origIO = globalThis.IntersectionObserver
const origRO = globalThis.ResizeObserver

beforeEach(async () => {
  ioInstances.length = 0
  resetInlineArtifactPoolForTest()
  globalThis.IntersectionObserver = MockIntersectionObserver as unknown as typeof IntersectionObserver
  await i18n.changeLanguage('en')
  document.documentElement.dataset.theme = 'light'
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  resetInlineArtifactPoolForTest()
  globalThis.IntersectionObserver = origIO
  globalThis.ResizeObserver = origRO
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('INV-V38-D07 / D08: Inline HTML & SVG Interactive Preview', () => {
  it('never mounts inline iframes during streaming, mounts inline card on committed assistant message, and deduplicates Source A + Source B', async () => {
    const demo = new DemoTransport()
    const htmlContent = '<!doctype html><html><head><title>Pricing</title></head><body><h1>Pro Plan</h1></body></html>'
    const readLocalPreviewFile = vi.fn(async () => ({
      file_name: 'pricing.html',
      display_path: '/tmp/pricing.html',
      content_utf8: htmlContent,
      byte_length: htmlContent.length,
    }))
    const tauriLike = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      readLocalPreviewFile,
      stageArtifactPreview: vi.fn(async () => ({ url: 'hex-artifact://localhost/tok-dedup-1', token: 'tok-dedup-1' })),
      revokeArtifactPreview: vi.fn(async () => {}),
    })
    await act(async () => {
      await useAppStore.getState().setClient(tauriLike)
    })

    // 1. Streaming LiveTurnMessageItem must NEVER mount an inline artifact card or iframe
    const streamContainer = await mountNode(
      <LiveTurnMessageItem
        liveTurn={{
          turn_id: 'turn-live-1',
          attempt_epoch: 1,
          bot_id: 'bot-architect',
          backend_id: 'claude-code',
          model_id: 'claude-sonnet',
          reasoning: '',
          reasoning_elapsed_ms: 0,
          live_tok_per_sec: null,
          tool_receipts: [],
          text: `\`\`\`html\n${htmlContent}\n\`\`\``,
        }}
        sessionId="sess-1"
        isGroupChat={false}
        switched={false}
        bots={[]}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
      />,
    )
    expect(streamContainer.querySelector('[data-slot="inline-artifact-card"]')).toBeNull()
    expect(streamContainer.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(streamContainer.querySelector('[data-inline-streaming-hint]')).not.toBeNull()

    // 2. Committed AssistantMessage with identical Source A fenced HTML + Source B committed receipt deduplicates to 1 card
    const receipt: ToolReceiptSummary = {
      call_id: 'call-write-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Wrote /tmp/pricing.html',
      affected_target: '/tmp/pricing.html',
      payload: { kind: 'file_edit', path: '/tmp/pricing.html', added: 1, removed: 0, diff_excerpt: '+<h1>Pro Plan</h1>' },
    }
    const entry: TimelineEntry = {
      session_id: 'sess-1',
      seq: 10,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-1',
        attempt_epoch: 1,
        bot_id: 'bot-architect',
        backend_id: 'claude-code',
        model_id: 'claude-sonnet',
        text: `Here is the mockup:\n\n\`\`\`html\n${htmlContent}\n\`\`\``,
        tool_receipts: [receipt],
        reasoning_summary: null,
        routing_rationale: null,
      },
    }
    const committedContainer = await mountNode(
      <ChatMessageItem
        entry={entry}
        sessionId="sess-1"
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={[]}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    const initialSourceACards = committedContainer.querySelectorAll('[data-slot="inline-artifact-card"]')
    const initialProbes = committedContainer.querySelectorAll('[data-slot="inline-artifact-probe"]')
    // B2: Source B with Source A candidates renders a lightweight 0px probe (no 240px flash) until dedup finishes
    expect(initialSourceACards.length).toBe(1)
    expect(initialProbes.length).toBe(1)

    // Intersect both -> Source B loads identical content -> deduplicates to 1 surviving card with merged file badge
    await act(async () => {
      initialSourceACards.forEach((c) => triggerIntersection(c, true))
      initialProbes.forEach((c) => triggerIntersection(c, true))
    })
    await flushMicrotasks()

    const survivingCards = committedContainer.querySelectorAll('[data-slot="inline-artifact-card"]')
    expect(survivingCards.length).toBe(1)
    expect(committedContainer.querySelectorAll('[data-slot="inline-artifact-probe"]').length).toBe(0)
    expect(survivingCards[0].textContent).toContain('/tmp/pricing.html')
  })

  it('B2 + N3: Source B keeps IO stable across re-renders, duplicate Source B never steals pool slots, identical fenced blocks get distinct IDs, and N3 guards fail-closed/popover close/aria-expanded', async () => {
    const demo = new DemoTransport()
    const dupHtml = '<p>Shared HTML</p>'
    const uniqueHtml = '<p>Unique File HTML</p>'
    let stageSeq = 0
    const revokedTokens: string[] = []
    const readLocalPreviewFile = vi.fn(async (p: string) => ({
      file_name: p.split('/').pop() ?? 'doc.html',
      display_path: p,
      content_utf8: p.includes('dup') ? dupHtml : uniqueHtml,
      byte_length: 32,
    }))
    const stageArtifactPreview = vi.fn(async () => {
      const token = `tok-b2-${++stageSeq}`
      return { url: `hex-artifact://localhost/${token}`, token }
    })
    const revokeArtifactPreview = vi.fn(async (token: string) => {
      revokedTokens.push(token)
    })
    const tauriLike = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      readLocalPreviewFile,
      stageArtifactPreview,
      revokeArtifactPreview,
    })
    await act(async () => {
      await useAppStore.getState().setClient(tauriLike)
    })

    // (a) Stable IO across parent re-renders for Source B
    const renderSourceB = (tick: number) => (
      <div data-tick={tick}>
        <InlineArtifactPreviewCard id="srcb-stable" kind="html" absPath="/tmp/unique.html" title="unique.html" onLoadedContent={() => {}} />
      </div>
    )
    const containerA = await mountNode(renderSourceB(1))
    const ioBefore = ioInstances.length
    const cardA = containerA.querySelector('[data-slot="inline-artifact-card"]')!
    await act(async () => {
      triggerIntersection(cardA, true)
    })
    await flushMicrotasks()
    await act(async () => {
      root!.render(<TooltipProvider delayDuration={0}>{renderSourceB(2)}</TooltipProvider>)
    })
    await act(async () => {
      root!.render(<TooltipProvider delayDuration={0}>{renderSourceB(3)}</TooltipProvider>)
    })
    expect(ioInstances.length).toBe(ioBefore)
    expect(revokedTokens).toEqual([])

    // (b) Source B duplicate of Source A must NOT claim a pool slot or evict existing 3 active cards
    resetInlineArtifactPoolForTest()
    ioInstances.length = 0
    revokedTokens.length = 0
    const dedupReceipt: ToolReceiptSummary = {
      call_id: 'call-dup-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Wrote /tmp/dup.html',
      affected_target: '/tmp/dup.html',
      payload: { kind: 'file_edit', path: '/tmp/dup.html', added: 1, removed: 0, diff_excerpt: '+<p>Shared HTML</p>' },
    }
    const dupEntry: TimelineEntry = {
      session_id: 'sess-b2',
      seq: 20,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-b2',
        attempt_epoch: 1,
        bot_id: 'bot-architect',
        backend_id: 'claude-code',
        model_id: 'claude-sonnet',
        text: `\`\`\`html\n${dupHtml}\n\`\`\`\n\n\`\`\`html\n${dupHtml}\n\`\`\``,
        tool_receipts: [dedupReceipt],
        reasoning_summary: null,
        routing_rationale: null,
      },
    }
    const containerB = await mountNode(
      <div>
        <InlineArtifactPreviewCard id="pre-1" kind="html" content="<p>A</p>" title="A" />
        <InlineArtifactPreviewCard id="pre-2" kind="html" content="<p>B</p>" title="B" />
        <InlineArtifactPreviewCard id="pre-3" kind="html" content="<p>C</p>" title="C" />
        <ChatMessageItem
          entry={dupEntry}
          sessionId="sess-b2"
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    // Activate pre-1, pre-2, pre-3 (pool now full at 3/3)
    for (const preId of ['pre-1', 'pre-2', 'pre-3']) {
      const el = containerB.querySelector(`[data-inline-artifact-id="${preId}"]`)!
      await act(async () => {
        triggerIntersection(el, true)
      })
    }
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['pre-1', 'pre-2', 'pre-3'])
    revokedTokens.length = 0

    // Intersect duplicate Source B probe -> must deduplicate without evicting any of pre-1/pre-2/pre-3
    const probe = containerB.querySelector('[data-slot="inline-artifact-probe"]')!
    expect(probe).not.toBeNull()
    await act(async () => {
      triggerIntersection(probe, true)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['pre-1', 'pre-2', 'pre-3'])
    expect(revokedTokens).toEqual([])

    // (c) Two identical fenced HTML blocks in the same message receive distinct deterministic pool IDs
    const msgCards = Array.from(containerB.querySelectorAll('article [data-slot="inline-artifact-card"]'))
    expect(msgCards.length).toBe(2)
    const id1 = msgCards[0].getAttribute('data-inline-artifact-id')
    const id2 = msgCards[1].getAttribute('data-inline-artifact-id')
    expect(id1).toBeTruthy()
    expect(id2).toBeTruthy()
    expect(id1).not.toBe(id2)
    await act(async () => {
      triggerIntersection(msgCards[0], true)
      triggerIntersection(msgCards[1], true)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds()).toContain(id1)
    expect(inlineArtifactPool.getActiveIds()).toContain(id2)

    // (d) N3: failed Source B load blocks empty workbench open & 0-byte export; SVG menu closes on Esc & outside pointerdown; aria-expanded toggles
    const failClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      readLocalPreviewFile: vi.fn(async () => {
        throw new Error('ENOENT')
      }),
    })
    await act(async () => {
      await useAppStore.getState().setClient(failClient)
    })
    const openSpy = vi.spyOn(useAppStore.getState(), 'openArtifactPreview')
    const exportSpy = vi.spyOn(useAppStore.getState(), 'exportArtifactFile')
    const containerC = await mountNode(
      <div>
        <InlineArtifactPreviewCard id="fail-b" kind="html" absPath="/tmp/missing.html" title="missing.html" />
        <InlineArtifactPreviewCard id="svg-n3" kind="svg" content="<svg><circle r='5'/></svg>" title="icon.svg" />
      </div>,
    )
    const failCard = containerC.querySelector('[data-inline-artifact-id="fail-b"]')!
    await act(async () => {
      failCard.querySelector<HTMLButtonElement>('[data-inline-artifact-expand]')!.click()
      failCard.querySelector<HTMLButtonElement>('[data-inline-artifact-export]')!.click()
    })
    await flushMicrotasks()
    expect(openSpy).not.toHaveBeenCalled()
    expect(exportSpy).not.toHaveBeenCalled()
    expect(failCard.getAttribute('data-inline-artifact-state')).toBe('error')

    const svgCard = containerC.querySelector('[data-inline-artifact-id="svg-n3"]')!
    const collapseBtn = svgCard.querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!
    expect(collapseBtn.getAttribute('aria-expanded')).toBe('true')
    await act(async () => {
      collapseBtn.click()
    })
    expect(collapseBtn.getAttribute('aria-expanded')).toBe('false')

    const svgExportBtn = svgCard.querySelector<HTMLButtonElement>('[data-inline-artifact-export]')!
    await act(async () => {
      svgExportBtn.click()
    })
    expect(svgCard.querySelector('[data-inline-svg-export-menu]')).not.toBeNull()
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    })
    expect(svgCard.querySelector('[data-inline-svg-export-menu]')).toBeNull()
    await act(async () => {
      svgExportBtn.click()
    })
    expect(svgCard.querySelector('[data-inline-svg-export-menu]')).not.toBeNull()
    await act(async () => {
      document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))
    })
    expect(svgCard.querySelector('[data-inline-svg-export-menu]')).toBeNull()
  })

  it('enforces lazy viewport staging, MAX_ACTIVE_INLINE_FRAMES=3 LRU eviction with revokeArtifactPreview, promote, workbench expand & collapse release', async () => {
    expect(MAX_ACTIVE_INLINE_FRAMES).toBe(3)
    const demo = new DemoTransport()
    let stageSeq = 0
    const stagedTokens: string[] = []
    const revokedTokens: string[] = []
    const stageArtifactPreview = vi.fn(async () => {
      const token = `tok-${++stageSeq}`
      stagedTokens.push(token)
      return { url: `hex-artifact://localhost/${token}`, token }
    })
    const revokeArtifactPreview = vi.fn(async (token: string) => {
      revokedTokens.push(token)
    })
    const tauriLike = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      stageArtifactPreview,
      revokeArtifactPreview,
    })
    await act(async () => {
      await useAppStore.getState().setClient(tauriLike)
    })

    const container = await mountNode(
      <div>
        <InlineArtifactPreviewCard id="c1" kind="html" content="<p>One</p>" title="One" />
        <InlineArtifactPreviewCard id="c2" kind="html" content="<p>Two</p>" title="Two" />
        <InlineArtifactPreviewCard id="c3" kind="html" content="<p>Three</p>" title="Three" />
        <InlineArtifactPreviewCard id="c4" kind="html" content="<p>Four</p>" title="Four" />
      </div>,
    )
    await flushMicrotasks()

    // Off-viewport: 0 staging calls
    expect(stageArtifactPreview).toHaveBeenCalledTimes(0)
    expect(container.querySelectorAll('[data-slot="artifact-sandbox-iframe"]').length).toBe(0)

    const cards = Array.from(container.querySelectorAll('[data-slot="inline-artifact-card"]'))
    // Enter viewport for c1, c2, c3 -> 3 active iframes
    for (let i = 0; i < 3; i += 1) {
      await act(async () => {
        triggerIntersection(cards[i], true)
      })
    }
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds().length).toBe(3)
    expect(container.querySelectorAll('[data-slot="artifact-sandbox-iframe"]').length).toBe(3)

    // Enter viewport for c4 -> evicts LRU c1, revokes c1 token, active remains strictly 3
    await act(async () => {
      triggerIntersection(cards[3], true)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds().length).toBe(3)
    expect(container.querySelectorAll('[data-slot="artifact-sandbox-iframe"]').length).toBe(3)
    expect(cards[0].getAttribute('data-inline-artifact-state')).toBe('hibernated')
    expect(revokedTokens).toContain('tok-1')

    // Click "Click to resume" on c1 -> promotes c1 and evicts LRU c2
    const resumeBtn = cards[0].querySelector<HTMLButtonElement>('[data-inline-artifact-resume]')!
    expect(resumeBtn).not.toBeNull()
    await act(async () => {
      resumeBtn.click()
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds()).toContain('c1')
    expect(cards[1].getAttribute('data-inline-artifact-state')).toBe('hibernated')
    expect(revokedTokens).toContain('tok-2')

    // Expand c3 to right workbench -> releases c3 inline iframe immediately & renders linked bar
    const expandBtn = cards[2].querySelector<HTMLButtonElement>('[data-inline-artifact-expand]')!
    await act(async () => {
      expandBtn.click()
    })
    await flushMicrotasks()
    expect(cards[2].getAttribute('data-inline-artifact-state')).toBe('linked')
    expect(cards[2].querySelector('[data-inline-artifact-linked-bar]')).not.toBeNull()
    expect(cards[2].querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(revokedTokens).toContain('tok-3')

    // Collapse c4 -> hides body wrap while keeping iframe alive (INV-V43-13 keep-alive across collapse)
    const collapseBtn = cards[3].querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!
    await act(async () => {
      collapseBtn.click()
    })
    await flushMicrotasks()
    expect(cards[3].getAttribute('data-inline-artifact-state')).toBe('collapsed')
    expect(cards[3].querySelector('[data-inline-artifact-body-wrap]')?.classList.contains('hidden')).toBe(true)
    expect(cards[3].querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
    expect(revokedTokens).not.toContain('tok-4')

    // Explicit release (e.g. session switch) revokes c4 immediately
    await act(async () => {
      inlineArtifactPool.release('c4', 'idle')
    })
    await flushMicrotasks()
    expect(cards[3].querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(revokedTokens).toContain('tok-4')
  })

  it('enforces [140, 460] height bounds, 80ms debounce, 6px deadband, source height stability, and dark-mode bare SVG light canvas', async () => {
    vi.useFakeTimers()
    expect(INLINE_ARTIFACT_HEIGHT_BOUNDS).toEqual({
      min: 140,
      max: 460,
      initial: 240,
      debounceMs: 80,
      deadbandPx: 6,
    })

    const fixedChannel = 'v38-inline-ch-1'
    vi.spyOn(artifactCsp, 'generateChannelToken').mockReturnValue(fixedChannel)
    document.documentElement.dataset.theme = 'dark'

    const bareSvg = '<svg viewBox="0 0 100 100"><path d="M10 10 L90 90" stroke="#000"/></svg>'
    const container = await mountNode(
      <InlineArtifactPreviewCard id="svg-1" kind="svg" content={bareSvg} title="Diagram" />,
    )
    const card = container.querySelector('[data-slot="inline-artifact-card"]')!
    await act(async () => {
      triggerIntersection(card, true)
      await Promise.resolve()
      await Promise.resolve()
    })

    const iframe = container.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe).not.toBeNull()
    expect(iframe.style.height).toBe('240px')
    // Dark-mode bare SVG gets automatic light canvas pad
    expect(iframe.className).toContain('bg-white/95')

    // Toggle dark-mode light canvas off
    const canvasToggle = container.querySelector<HTMLButtonElement>('[data-inline-artifact-canvas-toggle]')!
    await act(async () => {
      canvasToggle.click()
    })
    expect(iframe.className).not.toContain('bg-white/95')

    const fakeWin = {} as Window
    Object.defineProperty(iframe, 'contentWindow', { value: fakeWin, configurable: true })

    // Deadband (< 6px from 240 -> 244 ignored)
    await act(async () => {
      window.dispatchEvent(new MessageEvent('message', {
        source: fakeWin,
        origin: 'null',
        data: { channel: fixedChannel, type: 'resize', height: 244 },
      }))
      vi.advanceTimersByTime(100)
    })
    expect(iframe.style.height).toBe('240px')

    // Valid resize > 460 clamps to 460 after 80ms debounce and shows overflow pill
    await act(async () => {
      window.dispatchEvent(new MessageEvent('message', {
        source: fakeWin,
        origin: 'null',
        data: { channel: fixedChannel, type: 'resize', height: 720 },
      }))
      vi.advanceTimersByTime(40)
    })
    expect(iframe.style.height).toBe('240px')
    await act(async () => {
      vi.advanceTimersByTime(50)
    })
    expect(iframe.style.height).toBe('460px')
    expect(container.querySelector('[data-inline-artifact-overflow-expand]')).not.toBeNull()

    // Switching to Source view preserves exact remembered height (460px)
    const sourceToggle = container.querySelector<HTMLButtonElement>('[data-inline-artifact-source-toggle]')!
    await act(async () => {
      sourceToggle.click()
    })
    const sourceEl = container.querySelector<HTMLElement>('[data-inline-artifact-source]')!
    expect(sourceEl.style.height).toBe('460px')
  })
})

describe('INV-V38-D10: 3b Collapse Scroll Blank-Space Clamping', () => {
  it('unconditionally clamps physical scrollTop overshoot, tracks ResizeObserver shrinkage, and never pulls user reading mid-list history', async () => {
    let roCallback: ResizeObserverCallback | null = null
    class MockResizeObserver implements ResizeObserver {
      constructor(cb: ResizeObserverCallback) {
        roCallback = cb
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver

    let latestHook!: ReturnType<typeof useStickToBottom>
    function Harness({
      hasLiveTurn,
      count,
      onReady,
    }: {
      hasLiveTurn: boolean
      count: number
      onReady: (h: ReturnType<typeof useStickToBottom>) => void
    }) {
      const hook = useStickToBottom([count, hasLiveTurn], 48, 'sess-scroll')
      const { scrollRef, onScroll, onWheel } = hook
      useEffect(() => {
        onReady(hook)
      })
      return (
        <div ref={scrollRef} onScroll={onScroll} onWheel={onWheel} data-scroller>
          <div data-content>content</div>
        </div>
      )
    }

    const setLatestHook = (h: ReturnType<typeof useStickToBottom>) => {
      latestHook = h
    }
    const container = await mountNode(<Harness hasLiveTurn={true} count={10} onReady={setLatestHook} />)
    const scroller = container.querySelector<HTMLDivElement>('[data-scroller]')!

    let mockScrollHeight = 4200
    const mockClientHeight = 700
    let mockScrollTop = 3500
    let scrollTopWrites = 0
    Object.defineProperty(scroller, 'scrollHeight', { get: () => mockScrollHeight, configurable: true })
    Object.defineProperty(scroller, 'clientHeight', { get: () => mockClientHeight, configurable: true })
    Object.defineProperty(scroller, 'scrollTop', {
      get: () => mockScrollTop,
      set: (v: number) => {
        scrollTopWrites += 1
        mockScrollTop = v
      },
      configurable: true,
    })

    // 1. Live turn collapses (4200 -> 1800, maxScrollTop = 1100) while scrollTop was stuck at 3500 -> clamped to 1100
    mockScrollHeight = 1800
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Harness hasLiveTurn={false} count={11} onReady={setLatestHook} />
        </TooltipProvider>,
      )
    })
    expect(mockScrollTop).toBe(1100)

    // 2. Pinned at bottom, ResizeObserver fires shrinkage (1800 -> 1200, maxScrollTop = 500) -> clamped to 500
    mockScrollHeight = 1200
    await act(async () => {
      roCallback?.([], {} as ResizeObserver)
    })
    expect(mockScrollTop).toBe(500)

    // 3. User scrolls up mid-list (scrollTop = 200 <= maxScrollTop 1300): content shrinks/grows -> ZERO writes to scrollTop!
    mockScrollHeight = 2000
    mockScrollTop = 200
    await act(async () => {
      latestHook.onWheel({ deltaY: -120 } as React.WheelEvent<HTMLElement>)
      latestHook.onScroll()
    })
    scrollTopWrites = 0
    mockScrollHeight = 1500 // maxScrollTop = 800, still >= 200
    await act(async () => {
      roCallback?.([], {} as ResizeObserver)
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Harness hasLiveTurn={false} count={12} onReady={setLatestHook} />
        </TooltipProvider>,
      )
    })
    expect(scrollTopWrites).toBe(0)
    expect(mockScrollTop).toBe(200)

    // 4. Even when userScrolledUp is true, if scrollTop physically overshoots (> maxScrollTop + 1), unconditionally clamp
    // AND B3: async scroll event right after Rule 1 clamp must preserve userScrolledUp so subsequent growth does NOT pull to bottom,
    // AND rAF follow-up clamp must still clamp even if scrollTop === scrollHeight > maxScrollTop after lastObservedScrollHeightRef updated.
    const rafCallbacks: FrameRequestCallback[] = []
    const origRaf = globalThis.requestAnimationFrame
    globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) => {
      rafCallbacks.push(cb)
      return rafCallbacks.length
    }) as typeof requestAnimationFrame

    try {
      mockScrollTop = 950
      mockScrollHeight = 1000 // maxScrollTop = 300
      await act(async () => {
        roCallback?.([], {} as ResizeObserver)
      })
      expect(mockScrollTop).toBe(300)

      // Async scroll event arrives at the clamped offset (300) -> MUST preserve userScrolledUp!
      await act(async () => {
        latestHook.onScroll()
      })

      // Subsequent streaming growth (1000 -> 1400) must NOT pull user down to bottom!
      scrollTopWrites = 0
      mockScrollHeight = 1400
      await act(async () => {
        roCallback?.([], {} as ResizeObserver)
      })
      expect(scrollTopWrites).toBe(0)
      expect(mockScrollTop).toBe(300)

      // rAF follow-up clamp unconditionally clamps even when compositor lag leaves scrollTop === scrollHeight > maxScrollTop
      mockScrollTop = 1400 // === mockScrollHeight, > maxScrollTop (700)
      await act(async () => {
        const cb = rafCallbacks.pop()
        cb?.(16)
      })
      expect(mockScrollTop).toBe(700)
    } finally {
      globalThis.requestAnimationFrame = origRaf
    }
  })

  it('B1: virtualized ChatMessageList (>150 entries) with hostProvidesScrollPill=true & hostIsAtBottom=false does NOT pull scrolled-up user on liveTurn collapse', async () => {
    const entries: TimelineEntry[] = Array.from({ length: CHAT_VIRTUALIZE_THRESHOLD + 5 }, (_, idx) => ({
      session_id: 'sess-virt',
      seq: idx + 1,
      timestamp_ms: 1700000000000 + idx * 1000,
      kind: { kind: 'user_message', text: `History message ${idx + 1}`, attachments: [], mentions: [], reply_to: null },
    }))
    const liveTurn = {
      turn_id: 'turn-virt-live',
      attempt_epoch: 1,
      bot_id: 'bot-architect',
      backend_id: 'claude-code',
      model_id: 'claude-sonnet',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [],
      text: 'Streaming output...',
    }

    const renderList = (withLive: boolean, hostIsAtBottom: boolean) => (
      <div data-slot="chat-scroll-region" style={{ height: '600px', overflowY: 'auto' }}>
        <ChatMessageList
          entries={entries}
          liveTurn={withLive ? liveTurn : undefined}
          sessionId="sess-virt"
          isGroupChat={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          hostIsAtBottom={hostIsAtBottom}
        />
      </div>
    )

    const container = await mountNode(renderList(true, false))
    const scroller = container.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    let mockScrollHeight = 5000
    const mockClientHeight = 600
    let mockScrollTop = 1200 // User scrolled up mid-history (<= maxScrollTop 3400 even after collapse)
    let scrollTopWrites = 0
    Object.defineProperty(scroller, 'scrollHeight', { get: () => mockScrollHeight, configurable: true })
    Object.defineProperty(scroller, 'clientHeight', { get: () => mockClientHeight, configurable: true })
    Object.defineProperty(scroller, 'scrollTop', {
      get: () => mockScrollTop,
      set: (v: number) => {
        scrollTopWrites += 1
        mockScrollTop = v
      },
      configurable: true,
    })

    // Collapse liveTurn while user is scrolled up (hostIsAtBottom = false)
    mockScrollHeight = 4000
    await act(async () => {
      root!.render(<TooltipProvider delayDuration={0}>{renderList(false, false)}</TooltipProvider>)
    })
    expect(scrollTopWrites).toBe(0)
    expect(mockScrollTop).toBe(1200)
  })
})

describe('INV-V38-D09(UI): 3a ACP Global Ceiling Sync & Honest Effective Shield', () => {
  it('elevates global default_autonomy_tier via nativeCommand before SetSessionPermissionMode, aborts atomically on user_cancelled, and renders honest clamped shield', async () => {
    const demo = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    expect(useAppStore.getState().appSettings.default_autonomy_tier).toBe('l1')

    // 1. User cancels UpdateAppSettings -> atomic abort, 0 SetSessionPermissionMode calls, session remains controlled_approval
    const opsCancelled: string[] = []
    const origNative = demo.nativeCommand!.bind(demo)
    ;(demo as unknown as HexClient).nativeCommand = vi.fn(async (req) => {
      opsCancelled.push(req.op)
      if (req.op === 'update_app_settings') {
        throw new ProtocolErrorException({
          code: 'user_cancelled',
          message: 'User cancelled native approval',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origNative(req)
    }) as HexClient['nativeCommand']

    let okCancelled = true
    await act(async () => {
      okCancelled = await useAppStore.getState().setSessionPermissionMode(sid, 'workspace_auto')
    })
    expect(okCancelled).toBe(false)
    expect(opsCancelled).toEqual(['update_app_settings'])
    expect(useAppStore.getState().snapshots[sid]?.summary.permission_mode ?? 'controlled_approval').toBe('controlled_approval')

    // 2. User approves UpdateAppSettings -> sends update_app_settings(l2) FIRST, then set_session_permission_mode(workspace_auto)
    const opsApproved: Array<{ op: string; tier?: string; mode?: string }> = []
    ;(demo as unknown as HexClient).nativeCommand = vi.fn(async (req) => {
      if (req.op === 'update_app_settings') {
        opsApproved.push({ op: req.op, tier: req.patch.default_autonomy_tier ?? undefined })
      } else if (req.op === 'set_session_permission_mode') {
        opsApproved.push({ op: req.op, mode: req.mode })
      }
      return origNative(req)
    }) as HexClient['nativeCommand']

    let okApproved = false
    await act(async () => {
      okApproved = await useAppStore.getState().setSessionPermissionMode(sid, 'workspace_auto')
    })
    expect(okApproved).toBe(true)
    expect(opsApproved).toEqual([
      { op: 'update_app_settings', tier: 'l2' },
      { op: 'set_session_permission_mode', mode: 'workspace_auto' },
    ])
    expect(useAppStore.getState().appSettings.default_autonomy_tier).toBe('l2')

    // 3. Honest Effective Shield: when session is workspace_auto (L2) but global ceiling is l1, display effective L1 + clamp indicator
    await act(async () => {
      useAppStore.setState((s) => ({
        appSettings: { ...s.appSettings, default_autonomy_tier: 'l1' },
      }))
    })
    const container = await mountNode(
      <PermissionShieldControl mode="workspace_auto" onChange={() => {}} />,
    )
    const btn = container.querySelector<HTMLButtonElement>('[data-permission-shield-btn]')!
    expect(btn.getAttribute('data-permission-level')).toBe('L1')
    expect(btn.getAttribute('data-permission-session-level')).toBe('L2')
    expect(btn.getAttribute('data-permission-clamped')).toBe('true')
    expect(btn.querySelector('[data-permission-clamped-dot]')).not.toBeNull()

    await act(async () => {
      btn.click()
    })
    expect(document.body.querySelector('[data-permission-clamp-notice]')).not.toBeNull()

    // 4. N1: Stale client guard across await updateAppSettings
    await act(async () => {
      useAppStore.setState((s) => ({
        appSettings: { ...s.appSettings, default_autonomy_tier: 'l1' },
      }))
    })
    let resolveStaleUpdate!: (v: unknown) => void
    const staleNative = vi.fn(
      () =>
        new Promise((resolve) => {
          resolveStaleUpdate = resolve
        }),
    )
    ;(demo as unknown as HexClient).nativeCommand = staleNative as unknown as HexClient['nativeCommand']
    let stalePermPromise!: Promise<boolean>
    await act(async () => {
      stalePermPromise = useAppStore.getState().setSessionPermissionMode(sid, 'workspace_auto')
    })
    // Swap client before updateAppSettings resolves
    const freshDemo = new DemoTransport()
    await act(async () => {
      useAppStore.setState({ client: freshDemo })
      resolveStaleUpdate({
        op: 'app_settings_updated',
        settings: { ...useAppStore.getState().appSettings, default_autonomy_tier: 'l2' },
      })
      const ok = await stalePermPromise
      expect(ok).toBe(false)
    })
    expect(staleNative).toHaveBeenCalledTimes(1)

    // 5. N5: Ancestor parent_session_id chain (with cycle guard) clamps forked session shield
    await act(async () => {
      const parentSummary = {
        ...useAppStore.getState().sessions[0]!,
        session_id: 'sess-parent-ro',
        parent_session_id: 'sess-child-fork', // intentional cycle to test cycle guard
        permission_mode: 'read_only_plan' as const,
      }
      const childSummary = {
        ...useAppStore.getState().sessions[0]!,
        session_id: 'sess-child-fork',
        parent_session_id: 'sess-parent-ro',
        permission_mode: 'workspace_auto' as const,
      }
      useAppStore.setState((s) => ({
        appSettings: { ...s.appSettings, default_autonomy_tier: 'l3' },
        sessions: [childSummary, parentSummary, ...s.sessions],
      }))
    })
    const forkedContainer = await mountNode(
      <PermissionShieldControl mode="workspace_auto" sessionId="sess-child-fork" onChange={() => {}} />,
    )
    const forkedBtn = forkedContainer.querySelector<HTMLButtonElement>('[data-permission-shield-btn]')!
    expect(forkedBtn.getAttribute('data-permission-level')).toBe('L0')
    expect(forkedBtn.getAttribute('data-permission-clamped')).toBe('true')
  })
})

describe('INV-V38-D11(UI): 3c Stop::Truncated Honest Error Card + 1-Click Continuation', () => {
  it('maps output-truncated ContextOverflow to continue_truncated_turn while keeping input overflow distinct, suppresses duplicate retry, and fires localized continuation', async () => {
    const truncatedModel = parseStructuredChatError({
      code: 'context_overflow',
      message: 'Model output reached max token limit before finishing. Try narrowing the request or continuing in a follow-up turn.',
    })
    expect(truncatedModel.primaryAction?.kind).toBe('continue_truncated_turn')

    const inputOverflowModel = parseStructuredChatError({
      code: 'context_overflow',
      message: 'Prompt exceeds 200k input context window.',
    })
    expect(inputOverflowModel.primaryAction).toBeNull()

    const onContinue = vi.fn()
    const onRetry = vi.fn()
    const container = await mountNode(
      <StructuredErrorCard
        model={truncatedModel}
        canRetryTurn={true}
        onAction={() => {}}
        onRetryTurn={onRetry}
        onContinueTruncatedTurn={onContinue}
      />,
    )

    const continueBtn = container.querySelector<HTMLButtonElement>('[data-continue-truncated-btn]')!
    expect(continueBtn).not.toBeNull()
    expect(container.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    await act(async () => {
      continueBtn.click()
    })
    expect(onContinue).toHaveBeenCalledTimes(1)
    expect(onRetry).not.toHaveBeenCalled()

    // N4: When onContinueTruncatedTurn is omitted, no dead button is rendered
    const noHandlerContainer = await mountNode(
      <StructuredErrorCard model={truncatedModel} canRetryTurn={true} onAction={() => {}} onRetryTurn={onRetry} />,
    )
    expect(noHandlerContainer.querySelector('[data-continue-truncated-btn]')).toBeNull()

    // Localized zh-CN label check
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const zhModel = parseStructuredChatError({
      code: 'context_overflow',
      message: 'Model output reached max token limit before finishing.',
    })
    expect(zhModel.primaryAction?.label).toBe('继续生成剩余部分')
  })
})
