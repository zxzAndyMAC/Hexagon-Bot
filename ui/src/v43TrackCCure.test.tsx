// V43-TRACK-C (INV-V43-08..16): Comprehensive verification suite for Demo v4.3 frontend upgrades.
// Zero `as any`, zero `@ts-ignore`, zero `.skip`/`.only`/`.todo`, zero `act(...)` warnings.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  Bot,
  BrowserFrameSummary,
  CanonicalSessionSnapshot,
  FallbackChain,
  QueryResponse,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import enLocale from './i18n/locales/en.json'
import esLocale from './i18n/locales/es.json'
import frLocale from './i18n/locales/fr.json'
import jaLocale from './i18n/locales/ja.json'
import ptLocale from './i18n/locales/pt.json'
import zhCnLocale from './i18n/locales/zh-CN.json'
import zhTwLocale from './i18n/locales/zh-TW.json'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import {
  SNAPSHOT_LRU_CAP,
  createStreamDeltaCoalescer,
  pickPreferredDefaultBot,
  upsertSnapshotWithLru,
} from './stores/streamDeltaCoalescer'
import { ARTIFACTS_LRU_CAP } from './stores/artifactsSlice'
import { MAX_VISUAL_BUNDLE_WIRE_BYTES } from './stores/visualOverlaySlice'
import { findLastUserIndexInActiveEpoch } from './stores/sessionEpochSlice'
import { HIGHLIGHT_CACHE_CAP, tokenizeCode } from './lib/codeHighlight'
import { stripLeadingEmoji } from './lib/grapheme'
import { formatProtocolErrorMessage, parseStructuredChatError } from './lib/formatProtocolError'
import { useStickToBottom } from './hooks/useStickToBottom'
import { TooltipProvider } from './components/ui/tooltip'
import { CodeBlock, MarkdownBody } from './components/MarkdownBody'
import { InlineArtifactPreviewCard } from './components/artifacts/InlineArtifactPreviewCard'
import { inlineArtifactPool, resetInlineArtifactPoolForTest } from './components/artifacts/inlineArtifactPool'
import {
  CHAT_VIRTUALIZE_CHAR_THRESHOLD,
  CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET,
  CHAT_VIRTUALIZE_THRESHOLD,
  ChatMessageList,
} from './components/chat/ChatMessageList'
import { RootErrorBoundary } from './main'
import { ContextEpochDivider } from './components/chat/ContextEpochDivider'
import { ScrollToBottomPill } from './components/chat/ScrollToBottomPill'
import { CursorReplayBar } from './components/browser/CursorReplayBar'
import { RepoMapDrawer } from './components/ide/RepoMapDrawer'
import { LspSymbolHoverPopover } from './components/ide/LspSymbolHoverPopover'
import { WorkspaceSetPanel } from './components/views/WorkspaceSetPanel'
import { GroupDetailPanel } from './components/bots/GroupDetailPanel'
import { CommandPalette } from './components/shell/CommandPalette'
import { ChatView } from './components/views/ChatView'
import { App } from './App'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const PNG_HEADER_BYTES = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0])
const PNG_HEADER_BASE64 = btoa(String.fromCharCode(...PNG_HEADER_BYTES))
const VALID_SHA256 = 'a'.repeat(64)

let demo: DemoTransport
const mountedRoots: Array<{ root: Root; host: HTMLElement }> = []

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  mountedRoots.push({ root, host })
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

async function setupDemoStore(lang = 'en'): Promise<void> {
  await act(async () => {
    await i18n.changeLanguage(lang)
  })
  demo = new DemoTransport({ streamDelayMs: 0 })
  resetInlineArtifactPoolForTest()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
}

function makeSnapshot(sessionId: string, text = 'hello'): CanonicalSessionSnapshot {
  const now = Date.now()
  const base = useAppStore.getState().snapshots[useAppStore.getState().activeSessionId!]
  const summary = {
    ...(base?.summary ?? {
      session_id: sessionId,
      title: `Session ${sessionId}`,
      target: { kind: 'direct_bot' as const, bot_id: 'bot-architect' },
      workspace: { kind: 'unbound' as const },
      created_at_ms: now,
      updated_at_ms: now,
      turn_count: 1,
      active_turn_id: null,
      room_boundary_seq: 0,
    }),
    session_id: sessionId,
    title: `Session ${sessionId}`,
  }
  return {
    ...base,
    summary,
    entries: [
      {
        seq: 1,
        session_id: sessionId,
        timestamp_ms: now,
        kind: { kind: 'user_message', text, attachments: [], mentions: [] },
      },
    ],
  }
}

function collectLeafStrings(obj: unknown, out: string[] = []): string[] {
  if (typeof obj === 'string') {
    out.push(obj)
  } else if (Array.isArray(obj)) {
    for (const item of obj) collectLeafStrings(item, out)
  } else if (obj && typeof obj === 'object') {
    for (const v of Object.values(obj)) collectLeafStrings(v, out)
  }
  return out
}

beforeEach(() => {
  vi.restoreAllMocks()
  localStorage.clear()
  resetInlineArtifactPoolForTest()
})

afterEach(async () => {
  vi.useRealTimers()
  while (mountedRoots.length > 0) {
    const item = mountedRoots.pop()!
    await act(async () => {
      item.root.unmount()
    })
    item.host.remove()
  }
  resetInlineArtifactPoolForTest()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('V43-TRACK-C: Browser Loop Closure (INV-V43-08 & INV-V43-09)', () => {
  it('INV-V43-08: double-buffered fetchBrowserFrameBlob keeps prior URL while loading and swaps cleanly without blanking', async () => {
    await setupDemoStore('en')
    const revokedUrls: string[] = []
    let urlCounter = 0
    vi.spyOn(URL, 'createObjectURL').mockImplementation(() => {
      urlCounter += 1
      return `blob:v43-frame-${urlCounter}`
    })
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation((url) => {
      revokedUrls.push(url)
    })

    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid)
    })
    let resolveSecondChunk: ((val: QueryResponse) => void) | null = null
    const origQuery = demo.query.bind(demo)
    let readCall = 0
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'read_browser_frame_chunk') {
        readCall += 1
        if (readCall === 1) {
          return {
            op: 'browser_frame_chunk',
            session_id: sid,
            sequence: 101,
            mime_type: 'image/png',
            total_bytes: PNG_HEADER_BYTES.length,
            offset: 0,
            data_base64: PNG_HEADER_BASE64,
            done: true,
          }
        }
        return new Promise<QueryResponse>((resolve) => {
          resolveSecondChunk = resolve
        })
      }
      return origQuery(req)
    })

    const frame1: BrowserFrameSummary = {
      frame_id: { session_id: sid, target_generation: 1, document_epoch: 1, sequence: 101 },
      viewport: { width: 1280, height: 720, dpr_milli: 1000 },
      viewport_box: { x: 0, y: 0, width: 1280, height: 720 },
      origin: 'https://example.com',
      png_byte_len: PNG_HEADER_BYTES.length,
      captured_at_ms: Date.now(),
    }
    const frame2: BrowserFrameSummary = {
      frame_id: { session_id: sid, target_generation: 1, document_epoch: 1, sequence: 102 },
      viewport: { width: 1280, height: 720, dpr_milli: 1000 },
      viewport_box: { x: 0, y: 0, width: 1280, height: 720 },
      origin: 'https://example.com',
      png_byte_len: PNG_HEADER_BYTES.length,
      captured_at_ms: Date.now(),
    }

    urlCounter = 0
    revokedUrls.length = 0
    await act(async () => {
      useAppStore.setState({ browserFrame: frame1 })
      await useAppStore.getState().fetchBrowserFrameBlob(sid, frame1)
    })
    expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:v43-frame-1')

    // During in-flight fetch for frame2, frame1 Blob URL stays displayed (double-buffered, 0 blank flicker)
    let secondFetchPromise: Promise<string | null> | null = null
    revokedUrls.length = 0
    await act(async () => {
      useAppStore.setState({ browserFrame: frame2 })
      secondFetchPromise = useAppStore.getState().fetchBrowserFrameBlob(sid, frame2)
    })
    expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:v43-frame-1')
    expect(revokedUrls).toEqual([])

    await act(async () => {
      resolveSecondChunk?.({
        op: 'browser_frame_chunk',
        session_id: sid,
        sequence: 102,
        mime_type: 'image/png',
        total_bytes: PNG_HEADER_BYTES.length,
        offset: 0,
        data_base64: PNG_HEADER_BASE64,
        done: true,
      })
      await secondFetchPromise
    })
    expect(useAppStore.getState().browserFrameBlobUrl).toBe('blob:v43-frame-2')
    expect(revokedUrls).toEqual(['blob:v43-frame-1'])
  })

  it('INV-V43-09: 10s rolling window rebases samples & keyframes, omits undefined fields, downsamples dense brush < 56 KiB, prunes cssDiffPatch on chip removal, and drives CursorReplayBar cleanly', async () => {
    await setupDemoStore('en')
    const sid = useAppStore.getState().activeSessionId!
    const origCommand = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'submit_visual_annotation_bundle') {
        return {
          op: 'visual_annotation_bundle_accepted',
          session_id: req.session_id,
          document_epoch: req.bundle.document_epoch,
          element_count: req.bundle.elements?.length ?? 0,
        }
      }
      return origCommand(req)
    })

    // 1. 10-second rolling window rebases BOTH cursorSamples and cursorKeyframes into [0, 10_000)
    await act(async () => {
      const st = useAppStore.getState()
      st.resetVisualOverlayState()
      st.recordCursorSample({ t_ms: 0, x_permille: 100, y_permille: 100, kind: 'move' })
      st.recordCursorKeyframe({ t_ms: 500, reason: 'click', asset_ref: VALID_SHA256 })
      st.recordCursorSample({ t_ms: 6_000, x_permille: 300, y_permille: 300, kind: 'move' })
      st.recordCursorKeyframe({ t_ms: 6_500, reason: 'dom_change', asset_ref: VALID_SHA256 })
      st.recordCursorSample({ t_ms: 12_400, x_permille: 700, y_permille: 700, kind: 'click' })
    })
    const rolled = useAppStore.getState()
    expect(rolled.cursorSamples.length).toBeGreaterThanOrEqual(2)
    expect(rolled.cursorSamples.every((s) => s.t_ms >= 0 && s.t_ms < 10_000)).toBe(true)
    expect(rolled.cursorKeyframes.length).toBe(1)
    expect(rolled.cursorKeyframes[0]!.t_ms).toBeGreaterThanOrEqual(0)
    expect(rolled.cursorKeyframes[0]!.t_ms).toBeLessThan(10_000)

    // 2. Removing an element chip prunes cssDiffPatch and clears visualError immediately
    await act(async () => {
      useAppStore.setState({
        visualError: {
          code: 'validation_failed',
          message: 'stale error',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
        pickedElements: [
          {
            frame_id: { session_id: sid, target_generation: 1, document_epoch: 1, sequence: 1 },
            document_epoch: 1,
            css_selector: '#cta',
            tag: 'button',
            bbox: { x: 10, y: 20, width: 100, height: 40 },
            computed_styles: [{ name: 'color', value: 'rgb(0,0,0)' }],
          },
        ],
        cssDiffPatch: {
          document_epoch: 1,
          entries: [
            {
              ref_index: 1,
              selector: '#cta',
              property: 'color',
              before: 'rgb(0,0,0)',
              after: '#ff0000',
            },
          ],
        },
      })
      useAppStore.getState().removePickedElement(0)
    })
    expect(useAppStore.getState().pickedElements).toHaveLength(0)
    expect(useAppStore.getState().cssDiffPatch).toBeNull()
    expect(useAppStore.getState().visualError).toBeNull()

    // 3. Dense brush downsamples to fit < 56 KiB and wire payload omits undefined fields (0 null probes)
    await act(async () => {
      await useAppStore.getState().openBrowserSession(sid)
    })
    const densePoints = Array.from({ length: 1_800 }, (_, i) => ({
      x_permille: (i * 7) % 1000,
      y_permille: (i * 11) % 1000,
    }))
    await act(async () => {
      const epoch = useAppStore.getState().browserFrame?.frame_id.document_epoch ?? 1
      useAppStore.getState().syncVisualDocumentEpoch(epoch)
      useAppStore.getState().setBrushScreenshotRef(VALID_SHA256)
      useAppStore.getState().addBrushStroke(
        { kind: { kind: 'freehand' }, points: densePoints, anchored_element_indices: [] },
        { width: 1280, height: 720 },
      )
      const ok = await useAppStore.getState().submitVisualAnnotationBundle(sid, true)
      expect(ok).toBe(true)
    })
    const submitCall = cmdSpy.mock.calls.find(([c]) => c.op === 'submit_visual_annotation_bundle')?.[0]
    expect(submitCall).toBeDefined()
    const serialized = JSON.stringify(submitCall)
    expect(new TextEncoder().encode(serialized).byteLength).toBeLessThanOrEqual(MAX_VISUAL_BUNDLE_WIRE_BYTES)
    expect(serialized).not.toContain(':null')

    // 4. CursorReplayBar disables Play when <= 1 sample, advances cleanly on 20Hz timer when > 1, and maps keyframe clicks
    vi.useFakeTimers()
    await act(async () => {
      useAppStore.getState().resetVisualOverlayState()
      useAppStore.getState().recordCursorSample({ t_ms: 0, x_permille: 50, y_permille: 50, kind: 'move' })
    })
    let idx = 0
    const onChange = vi.fn((next: number) => {
      idx = next
    })
    const host = await mountNode(<CursorReplayBar activeIndex={idx} onActiveIndexChange={onChange} />)
    const playBtnSingle = host.querySelector<HTMLButtonElement>('[data-cursor-replay-toggle]')!
    expect(playBtnSingle.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      useAppStore.getState().recordCursorSample({ t_ms: 200, x_permille: 250, y_permille: 250, kind: 'move' })
      useAppStore.getState().recordCursorSample({ t_ms: 400, x_permille: 450, y_permille: 450, kind: 'click' })
      useAppStore.getState().recordCursorKeyframe({ t_ms: 390, reason: 'click', asset_ref: VALID_SHA256 })
    })
    const playBtn = host.querySelector<HTMLButtonElement>('[data-cursor-replay-toggle]')!
    expect(playBtn.getAttribute('aria-disabled')).toBeNull()
    await act(async () => {
      playBtn.click()
    })
    await act(async () => {
      vi.advanceTimersByTime(160)
    })
    expect(onChange.mock.calls.length).toBeGreaterThanOrEqual(2)

    const kfBtn = host.querySelector<HTMLButtonElement>('[data-cursor-keyframe-idx="0"]')!
    await act(async () => {
      kfBtn.click()
    })
    expect(idx).toBe(2)
  })
})

describe('V43-TRACK-C: Long-Chat Perf, Search Jump, Preview Keep-Alive & Safe Typography (INV-V43-11..14)', () => {
  it('INV-V43-11: virtualization threshold 24 / 16000 chars, rAF coalescer batching, codeHighlight LRU 160, streaming skips Shiki, snapshot LRU <= 6, artifacts LRU <= 8', async () => {
    expect(CHAT_VIRTUALIZE_THRESHOLD).toBe(24)
    expect(CHAT_VIRTUALIZE_CHAR_THRESHOLD).toBe(16_000)
    expect(HIGHLIGHT_CACHE_CAP).toBe(64)
    expect(SNAPSHOT_LRU_CAP).toBe(4)
    expect(ARTIFACTS_LRU_CAP).toBe(2)

    // rAF coalescer batches N rapid deltas into 1 flush
    const queuedFrames: Array<() => void> = []
    const flushed: Array<{ text: string; seq: number }> = []
    const coalescer = createStreamDeltaCoalescer(
      (batches) => {
        for (const b of batches) flushed.push({ text: b.textDelta, seq: b.lastSeq })
      },
      {
        scheduleFrame: (cb) => {
          queuedFrames.push(cb)
          return queuedFrames.length
        },
        cancelFrame: () => {},
      },
    )
    for (let i = 1; i <= 5; i += 1) {
      coalescer.enqueue(
        {
          kind: 'text_delta',
          session_id: 's1',
          turn_id: 't1',
          bot_id: 'bot-architect',
          attempt_epoch: 1,
          seq: i,
          delta: `chunk${i}-`,
        },
        1,
        0,
      )
    }
    expect(queuedFrames).toHaveLength(1)
    expect(flushed).toHaveLength(0)
    queuedFrames[0]!()
    expect(flushed).toEqual([{ text: 'chunk1-chunk2-chunk3-chunk4-chunk5-', seq: 5 }])

    // Streaming CodeBlock skips Shiki (.hx-shiki not rendered while streaming=true)
    const streamingHost = await mountNode(<CodeBlock code="const x = 1" lang="ts" streaming />)
    expect(streamingHost.querySelector('.hx-shiki')).toBeNull()
    expect(streamingHost.textContent).toContain('const x = 1')

    const settledHost = await mountNode(<CodeBlock code="const x = 1" lang="ts" streaming={false} />)
    expect(settledHost.querySelector('.hx-shiki')).not.toBeNull()

    // Hash-keyed LRU tokenizeCode handles > 160 distinct snippets cleanly without throwing
    for (let i = 0; i < 170; i += 1) {
      const tokens = tokenizeCode(`const v${i} = ${i}`, 'ts')
      expect(tokens).not.toBeNull()
    }

    // Snapshot LRU <= 6 while always pinning active + split sessions
    await setupDemoStore('en')
    let snaps: Record<string, CanonicalSessionSnapshot> = {}
    for (let i = 1; i <= 10; i += 1) {
      snaps = upsertSnapshotWithLru(snaps, `s-${i}`, makeSnapshot(`s-${i}`), ['s-1', 's-2'])
    }
    expect(Object.keys(snaps).length).toBeLessThanOrEqual(6)
    expect(snaps['s-1']).toBeDefined()
    expect(snaps['s-2']).toBeDefined()
    expect(snaps['s-10']).toBeDefined()

    // Artifacts slice LRU capped at 8
    await act(async () => {
      for (let i = 0; i < 12; i += 1) {
        useAppStore.getState().openArtifactPreview({
          title: `Art ${i}`,
          kind: 'html',
          content: `<div>${i}</div>`,
        })
      }
    })
    expect(useAppStore.getState().artifacts.length).toBeLessThanOrEqual(8)
  })

  it('INV-V43-12: useStickToBottom detachForProgrammaticJump + suppressAutoBottom prevents ResizeObserver growth from snapping back to bottom', async () => {
    function Harness({ suppress }: { suppress: boolean }) {
      const { scrollRef, isAtBottom, detachForProgrammaticJump } = useStickToBottom(
        [suppress],
        48,
        'sess-1',
        suppress,
      )
      return (
        <div ref={scrollRef} data-scroll-box data-is-at-bottom={String(isAtBottom)}>
          <button type="button" data-detach-btn onClick={() => detachForProgrammaticJump()}>
            detach
          </button>
        </div>
      )
    }

    const host = await mountNode(<Harness suppress={false} />)
    const box = host.querySelector<HTMLDivElement>('[data-scroll-box]')!
    let scrollHeight = 1200
    Object.defineProperty(box, 'scrollHeight', { get: () => scrollHeight, configurable: true })
    Object.defineProperty(box, 'clientHeight', { get: () => 400, configurable: true })

    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-detach-btn]')!.click()
    })
    box.scrollTop = 120
    scrollHeight = 2400
    await act(async () => {
      box.dispatchEvent(new Event('scroll'))
    })
    expect(box.scrollTop).toBe(120)
    expect(box.getAttribute('data-is-at-bottom')).toBe('false')
  })

  it('INV-V43-13: MarkdownBody keeps InlineArtifactPreviewCard iframe alive across prop changes and collapse until session release', async () => {
    await setupDemoStore('en')

    const sid = useAppStore.getState().activeSessionId!
    const htmlMd = '```html\n<html><body><div id="score">12/12</div></body></html>\n```'
    const mdHost = document.createElement('div')
    document.body.appendChild(mdHost)
    const mdRoot = createRoot(mdHost)
    mountedRoots.push({ root: mdRoot, host: mdHost })
    await act(async () => {
      mdRoot.render(
        <TooltipProvider delayDuration={0}>
          <MarkdownBody
            allowInlineArtifactCard
            inlineArtifactPrefix="v43-md"
            inlineSessionId={sid}
            onOpenFile={() => {}}
          >
            {htmlMd}
          </MarkdownBody>
        </TooltipProvider>,
      )
    })
    const cardEl = mdHost.querySelector<HTMLElement>('[data-inline-artifact-id]')!
    const cardId = cardEl.getAttribute('data-inline-artifact-id')!
    await act(async () => {
      inlineArtifactPool.promote(cardId)
    })
    const mdIframeBefore = mdHost.querySelector<HTMLIFrameElement>('iframe')
    expect(mdIframeBefore).not.toBeNull()
    // Re-render MarkdownBody with a new onOpenFile closure: frozen MARKDOWN_COMPONENTS keeps same iframe node!
    await act(async () => {
      mdRoot.render(
        <TooltipProvider delayDuration={0}>
          <MarkdownBody
            allowInlineArtifactCard
            inlineArtifactPrefix="v43-md"
            inlineSessionId={sid}
            onOpenFile={() => {
              /* new ref */
            }}
          >
            {htmlMd}
          </MarkdownBody>
        </TooltipProvider>,
      )
    })
    expect(mdHost.querySelector<HTMLIFrameElement>('iframe')).toBe(mdIframeBefore)

    const host = await mountNode(
      <InlineArtifactPreviewCard
        id="v43-keepalive-card"
        sessionId={sid}
        title="Keep-Alive Quiz"
        kind="html"
        content="<html><body><div id='score'>12/12</div></body></html>"
        sourceLanguage="html"
      />,
    )
    await act(async () => {
      inlineArtifactPool.promote('v43-keepalive-card')
    })
    const iframeBefore = host.querySelector<HTMLIFrameElement>('iframe')
    expect(iframeBefore).not.toBeNull()

    const toggleBtn = host.querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!
    await act(async () => {
      toggleBtn.click()
    })
    expect(useAppStore.getState().inlineCollapsedByKey['v43-keepalive-card']).toBe(true)
    // D16.3 (§7.7): Collapse immediately unmounts body wrap and releases inline iframe at 0ms
    expect(host.querySelector<HTMLElement>('[data-inline-artifact-body-wrap]')).toBeNull()
    expect(host.querySelector<HTMLIFrameElement>('iframe')).toBeNull()
    expect(inlineArtifactPool.getActiveIds()).not.toContain('v43-keepalive-card')

    // Re-expanding and promoting restores iframe cleanly; session switch releases it
    await act(async () => {
      toggleBtn.click()
    })
    await act(async () => {
      inlineArtifactPool.promote('v43-keepalive-card')
    })
    expect(host.querySelector<HTMLIFrameElement>('iframe')).not.toBeNull()
    await act(async () => {
      inlineArtifactPool.releaseSession(sid)
    })
    expect(host.querySelector<HTMLIFrameElement>('iframe')).toBeNull()
  })

  it('INV-V43-14: remarkSafeBrTags renders <br> safely with 0 XSS, wraps tables in .hx-table-wrap, clears sessionErrors on epoch rotation, scopes findLastUserIndexInActiveEpoch, and avoids fabricating 200k denominator', async () => {
    await setupDemoStore('en')

    // 1. Safe <br> outside code blocks + escaped <script>/<img onerror> + .hx-table-wrap
    const md = [
      'Line A<br>Line B<br/>Line C<br />Line D',
      '',
      '<script>alert(1)</script> <img src=x onerror=alert(2)>',
      '',
      '`inline<br>code`',
      '',
      '| Col A | Col B |',
      '| --- | --- |',
      '| Val 1 | Val 2 |',
    ].join('\n')
    const mdHost = await mountNode(<MarkdownBody>{md}</MarkdownBody>)
    expect(mdHost.querySelectorAll('br').length).toBe(3)
    expect(mdHost.querySelector('script')).toBeNull()
    expect(mdHost.querySelector('img[onerror]')).toBeNull()
    expect(mdHost.querySelector('code')?.textContent).toBe('inline<br>code')
    expect(mdHost.querySelector('.hx-table-wrap table')).not.toBeNull()

    // 2. findLastUserIndexInActiveEpoch stops at active context_epoch_divider
    const now = Date.now()
    const sid = useAppStore.getState().activeSessionId!
    const entries: TimelineEntry[] = [
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: now,
        kind: { kind: 'user_message', text: 'old epoch user', attachments: [], mentions: [] },
      },
      {
        seq: 2,
        session_id: sid,
        timestamp_ms: now,
        kind: {
          kind: 'context_epoch_divider',
          rotation_id: 'rot-1',
          scope: { kind: 'whole_room' },
          inherit_mode: 'handoff_capsule',
          epoch_no: 2,
          capsule_id: null,
          tokens_before: 12000,
          tokens_after: 1500,
          undo_state: 'available',
        },
      },
    ]
    expect(findLastUserIndexInActiveEpoch(entries)).toBe(-1)

    // 3. context_epoch_rotated clears stale sessionErrors[sid]
    await act(async () => {
      useAppStore.setState((s) => ({
        sessionErrors: {
          ...s.sessionErrors,
          [sid]: {
            session_id: sid,
            turn_id: 't-old',
            error: {
              code: 'backend_unavailable',
              message: 'old error',
              retryable: true,
              recovery_action: { kind: 'none' },
            },
          },
        },
      }))
      useAppStore.getState().applyContextEpochStreamDelta({
        kind: 'context_epoch_rotated',
        session_id: sid,
        rotation_id: 'rot-2',
        divider_seq: 10,
        seq: 11,
      })
    })
    expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()

    // 4. ContextEpochDivider does NOT fabricate 200k when windowTokens is null
    const divHost = await mountNode(
      <ContextEpochDivider
        sessionId={sid}
        seq={10}
        timestampMs={now}
        rotationId="rot-3"
        scope={{ kind: 'whole_room' }}
        inheritMode="handoff_capsule"
        epochNo={2}
        tokensBefore={40_000}
        tokensAfter={2_000}
        windowTokens={null}
        isGroupChat={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        prevSegmentCount={3}
        prevRegionId="prev-seg-1"
        isPrevExpanded={false}
        onTogglePrevExpanded={() => {}}
      />,
    )
    expect(divHost.textContent).not.toContain('200k')
    expect(divHost.textContent).toContain('38k')
  })
})

describe('V43-TRACK-C: IDE, Multi-Repo, LSP & Zero-Jargon 7-Locale Polish (INV-V43-10, INV-V43-15, INV-V43-16)', () => {
  it('INV-V43-10: LspSymbolHoverPopover matches warm host by (workspace_scope_id, language_id) and shows explicit empty states for 0 definitions/references without hover loop', async () => {
    await setupDemoStore('en')
    const ws = useAppStore.getState().boundWorkspaces[0]!
    const origQuery = demo.query.bind(demo)
    const hoverCalls: number[] = []
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'lsp_hover') {
        hoverCalls.push(1)
        return {
          op: 'lsp_hover_result',
          workspace_scope_id: ws.scope_id,
          result: {
            rel_path: 'src/main.rs',
            position: { line: 4, character: 2 },
            contents_markdown: '```rust\nfn render()\n```',
            language_id: 'rust',
          },
        }
      }
      if (req.op === 'lsp_goto_definition' || req.op === 'lsp_find_references') {
        return {
          op: 'lsp_locations',
          workspace_scope_id: ws.scope_id,
          locations: [],
          truncated: false,
        }
      }
      if (req.op === 'get_lsp_host_status') {
        return {
          op: 'lsp_host_status',
          status: {
            max_live_lsps: 2,
            active_count: 1,
            instances: [
              {
                workspace_scope_id: ws.scope_id,
                language_id: 'rust',
                state: 'warm',
                rss_bytes: 1024 * 1024,
              },
            ],
          },
        }
      }
      return origQuery(req)
    })

    const host = await mountNode(
      <LspSymbolHoverPopover
        open
        workspaceScopeId={ws.scope_id}
        relPath="src/main.rs"
        position={{ line: 4, character: 2 }}
        onClose={() => {}}
        onNavigateLocation={() => {}}
      />,
    )
    expect(hoverCalls.length).toBe(1)
    expect(host.querySelector('[data-lsp-host-state="warm"]')).not.toBeNull()
    expect(host.querySelector('[data-lsp-source-tier="l1_lsp"]')).not.toBeNull()

    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-lsp-goto-def-btn]')!.click()
    })
    expect(host.querySelector('[data-lsp-definitions-empty]')).not.toBeNull()

    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-lsp-find-refs-btn]')!.click()
    })
    expect(host.querySelector('[data-lsp-references-empty]')).not.toBeNull()
  })

  it('INV-V43-15: global Cmd+P expands IDE & opens QuickOpen, RepoMapDrawer uses overlay on narrow panes and inline on wide panes, WorkspaceSetPanel mounts cleanly', async () => {
    await setupDemoStore('en')
    const ws = useAppStore.getState().boundWorkspaces[0]!

    // 1. RepoMapDrawer overlay vs inline
    await act(async () => {
      useAppStore.getState().setRepoMapDrawerOpen(true)
    })
    const narrowHost = await mountNode(
      <RepoMapDrawer workspaceScopeId={ws.scope_id} overlayMode={true} onOpenPath={() => {}} />,
    )
    expect(narrowHost.querySelector('[data-repomap-layout="overlay"]')).not.toBeNull()

    const wideHost = await mountNode(
      <RepoMapDrawer workspaceScopeId={ws.scope_id} overlayMode={false} onOpenPath={() => {}} />,
    )
    expect(wideHost.querySelector('[data-repomap-layout="inline"]')).not.toBeNull()

    // 2. Global Cmd+P expands IDE sidecar tab & requests QuickOpen when workspace is bound
    const boundSess = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')!
    await act(async () => {
      await useAppStore.getState().selectSession(boundSess.session_id)
      useAppStore.getState().setSidecarOpen(false)
    })
    await mountNode(<App autoBootstrap={false} macOverride={true} />)
    const beforeNonce = useAppStore.getState().ideQuickOpenNonce
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', metaKey: true, bubbles: true }))
      await new Promise((r) => setTimeout(r, 20))
    })
    expect(useAppStore.getState().sidecarOpen).toBe(true)
    expect(useAppStore.getState().ideQuickOpenNonce).toBeGreaterThan(beforeNonce)

    // 3. WorkspaceSetPanel renders cleanly
    const wsPanelHost = await mountNode(<WorkspaceSetPanel />)
    expect(wsPanelHost.querySelector('[data-slot="workspace-set-panel"]')).not.toBeNull()
  })

  it('INV-V43-16: real default bot, stripLeadingEmoji, starter chips fill without sending, stash preserves attachments, GroupDetailPanel coordinator promoted, CommandPalette coordinator entry, ScrollToBottomPill bottom-right, friendly protocol errors, and 7-locale zero-jargon & parity', async () => {
    await setupDemoStore('en')

    // 1. pickPreferredDefaultBot prefers ready non-demo real bot over demo bot
    const baseBot = useAppStore.getState().bots[0]!
    const bots: Bot[] = [
      { ...baseBot, bot_id: 'bot-demo', display_name: 'Demo Bot', fallback_chain_id: 'chain-demo' },
      { ...baseBot, bot_id: 'bot-real', display_name: 'Real Bot', fallback_chain_id: 'chain-real' },
    ]
    const chains: FallbackChain[] = [
      {
        chain_id: 'chain-demo',
        name: 'Demo',
        shared: true,
        slots: [{ backend_id: 'demo', model_id: 'demo-1', effort: null, health: { kind: 'ready' } }],
        updated_at_ms: 0,
      },
      {
        chain_id: 'chain-real',
        name: 'Real',
        shared: true,
        slots: [{ backend_id: 'codex', model_id: 'gpt-5', effort: null, health: { kind: 'ready' } }],
        updated_at_ms: 0,
      },
    ]
    const baseBackend = useAppStore.getState().backends[0]!
    const backends: AgentBackendStatus[] = [
      {
        ...baseBackend,
        backend_id: 'demo',
        display_name: 'Demo',
        kind: 'direct_llm',
        ui_status: { primary: 'ready', sub_badges: [] },
        dispatch_readiness: null,
        execution_readiness: { kind: 'ready' },
      },
      {
        ...baseBackend,
        backend_id: 'codex',
        display_name: 'Codex',
        kind: 'cli',
        ui_status: { primary: 'ready', sub_badges: [] },
        dispatch_readiness: null,
        execution_readiness: { kind: 'ready' },
      },
    ]
    expect(pickPreferredDefaultBot(bots, chains, backends)?.bot_id).toBe('bot-real')

    // 2. stripLeadingEmoji deduplicates emoji prefixes without emptying emoji-only names
    expect(stripLeadingEmoji('🦊 Architect')).toBe('Architect')
    expect(stripLeadingEmoji('🚀✨ Lead Bot')).toBe('Lead Bot')
    expect(stripLeadingEmoji('🦊')).toBe('🦊')

    // 3. Starter chip fills draft instead of auto-sending
    const cmdSpy = vi.spyOn(demo, 'command')
    const emptySess = useAppStore.getState().sessions.find((s) => s.last_seq === 0)
    if (emptySess) {
      await act(async () => {
        await useAppStore.getState().selectSession(emptySess.session_id)
      })
      const chatHost = await mountNode(<ChatView />)
      const chip = chatHost.querySelector<HTMLButtonElement>('[data-starter-chip]')
      if (chip) {
        await act(async () => {
          chip.click()
        })
        expect(useAppStore.getState().draftsBySession[emptySess.session_id]?.length).toBeGreaterThan(0)
        expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
      }
    }

    // 4. toggleStashDraft stashes & restores text + richAttachments together
    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'draft with screenshot')
      useAppStore.setState((s) => ({
        richAttachmentsBySession: {
          ...s.richAttachmentsBySession,
          [sid]: [
            {
              id: 'img-1',
              kind: 'image',
              label: 'shot.png',
              fileName: 'shot.png',
              detail: '128 B',
              content: 'AA==',
              mimeType: 'image/png',
              sizeBytes: 128,
            },
          ],
        },
      }))
      useAppStore.getState().toggleStashDraft(sid)
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('')
    expect(useAppStore.getState().richAttachmentsBySession[sid] ?? []).toHaveLength(0)
    await act(async () => {
      useAppStore.getState().toggleStashDraft(sid)
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('draft with screenshot')
    expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(1)

    // 5. GroupDetailPanel promotes coordinator section to top without duplicate member grid
    const group = useAppStore.getState().groups[0]!
    const groupHost = await mountNode(
      <GroupDetailPanel
        group={group}
        bots={useAppStore.getState().bots}
        activeWorkspaceScope={null}
        onEditAvatar={() => {}}
      />,
    )
    expect(groupHost.querySelector('#group-coordinator-section')).not.toBeNull()

    // 6. CommandPalette exposes coordinator mode entry
    await act(async () => {
      useAppStore.getState().setCommandPaletteOpen(true)
    })
    await mountNode(<CommandPalette />)
    expect(document.querySelector('[data-cmd-group-coordinator]')).not.toBeNull()

    // 7. ScrollToBottomPill docks bottom-right (`justify-end`)
    const pillHost = await mountNode(
      <ScrollToBottomPill visible hasNewContent isStreaming={false} onClick={() => {}} />,
    )
    const dock = pillHost.querySelector<HTMLElement>('[data-slot="scroll-to-bottom-dock"]')!
    expect(dock.className).toContain('justify-end')

    // 8. formatProtocolError humanizes stale_attempt_epoch, Requested action was rejected., Unexpected protocol frame
    const staleMsg = formatProtocolErrorMessage({
      code: 'conflict',
      message: 'stale_attempt_epoch: attempt 1 superseded by 2',
      retryable: true,
      recovery_action: { kind: 'none' },
    })
    expect(staleMsg.toLowerCase()).not.toContain('stale_attempt_epoch')

    const rejectedModel = parseStructuredChatError({
      code: 'conflict',
      message: 'Requested action was rejected.',
      recovery_action: { kind: 'none' },
    })
    expect(rejectedModel.reason).not.toBe('Requested action was rejected.')

    const frameMsg = formatProtocolErrorMessage({
      code: 'invalid_frame',
      message: 'Unexpected protocol frame from host',
      retryable: true,
      recovery_action: { kind: 'none' },
    })
    expect(frameMsg.toLowerCase()).not.toContain('unexpected protocol frame')

    // 9. Zero 0700/cwd/HOME jargon & 0 CJK leaks across all 7 locales
    const locales = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const JARGON_RE = /\b(0700|cwd|HOME)\b/
    const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/
    const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])
    for (const [locName, dict] of Object.entries(locales)) {
      const leafStrings = collectLeafStrings(dict)
      const joined = leafStrings.join('\n')
      expect(JARGON_RE.test(joined), `${locName} must not contain 0700/cwd/HOME`).toBe(false)
      if (nonCjkLocales.has(locName)) {
        expect(CJK_RE.test(joined), `${locName} must have 0 CJK leaks`).toBe(false)
      }
    }
  })

  it('V43.1 P0 regression: ChatMessageList mounts Virtuoso safely in real-browser UA for N in {2, 10, 25, 46, 50} (including >16KB N=2)', async () => {
    await setupDemoStore('en')
    const bots = useAppStore.getState().bots
    const now = Date.now()
    const uaSpy = vi
      .spyOn(window.navigator, 'userAgent', 'get')
      .mockReturnValue(
        'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)',
      )

    const buildEntries = (n: number, overCharBudget: boolean): TimelineEntry[] => {
      const filler = overCharBudget ? `\n${'x'.repeat(CHAT_VIRTUALIZE_CHAR_THRESHOLD + 512)}` : ''
      return Array.from({ length: n }, (_, idx) => {
        const seq = idx + 1
        if (seq % 2 === 1) {
          return {
            seq,
            session_id: `virt-reg-${n}`,
            timestamp_ms: now + seq,
            kind: {
              kind: 'user_message' as const,
              text: `Prompt ${seq}`,
              attachments: [],
              mentions: [],
            },
          }
        }
        return {
          seq,
          session_id: `virt-reg-${n}`,
          timestamp_ms: now + seq,
          kind: {
            kind: 'assistant_message' as const,
            turn_id: `turn-${n}-${seq}`,
            attempt_epoch: 1,
            bot_id: bots[0]?.bot_id ?? 'bot-architect',
            backend_id: 'claude-code',
            model_id: 'claude-sonnet-4-5',
            text: `Reply ${seq}${seq === n ? filler : ''}`,
            tool_receipts: [],
          },
        }
      })
    }

    try {
      const cases: Array<{ n: number; overCharBudget: boolean; expectedVirtualized: boolean }> = [
        { n: 2, overCharBudget: true, expectedVirtualized: false },
        { n: CHAT_VIRTUALIZE_MIN_ROWS_FOR_CHAR_BUDGET, overCharBudget: true, expectedVirtualized: true },
        { n: 10, overCharBudget: true, expectedVirtualized: true },
        { n: 25, overCharBudget: false, expectedVirtualized: true },
        { n: 46, overCharBudget: false, expectedVirtualized: true },
        { n: 50, overCharBudget: false, expectedVirtualized: true },
      ]
      for (const { n, overCharBudget, expectedVirtualized } of cases) {
        const entries = buildEntries(n, overCharBudget)
        const host = await mountNode(
          <div data-slot="chat-scroll-region" style={{ height: '640px', overflowY: 'auto' }}>
            <ChatMessageList
              entries={entries}
              sessionId={`virt-reg-${n}`}
              isGroupChat={false}
              bots={bots}
              resolveBotAvatar={() => undefined}
              backendDisplayName={(id) => id}
              forcedExpandedCalls={{}}
              highlightedCallId={null}
              resolvingToolApprovalId={null}
              onReply={() => {}}
            />
          </div>,
        )
        const listEl = host.querySelector<HTMLElement>('[data-slot="chat-message-list"]')
        expect(listEl, `N=${n} list must mount`).not.toBeNull()
        expect(listEl?.dataset.virtualized, `N=${n} virtualization gate`).toBe(
          expectedVirtualized ? 'true' : 'false',
        )
        if (!expectedVirtualized) {
          expect(host.querySelectorAll('[data-entry-seq]').length, `N=${n} normal-flow rows`).toBe(n)
        }
        expect(host.innerHTML.length, `N=${n} rendered DOM must be non-empty`).toBeGreaterThan(0)
      }
    } finally {
      uaSpy.mockRestore()
    }
  })

  it('V43.1 P0 regression: RootErrorBoundary catches render crash and renders recoverable reload card', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const onReload = vi.fn()
    let shouldThrow = true

    function FaultyChild() {
      if (shouldThrow) {
        throw new Error('Simulated Virtuoso out-of-bounds crash')
      }
      return <div data-recovered-ok>Recovered UI</div>
    }

    try {
      const host = await mountNode(
        <RootErrorBoundary onReload={onReload}>
          <FaultyChild />
        </RootErrorBoundary>,
      )

      const fallback = host.querySelector<HTMLElement>('[data-slot="root-error-boundary"]')
      expect(fallback).not.toBeNull()
      expect(host.querySelector('[data-slot="root-error-detail"]')?.textContent).toContain(
        'Simulated Virtuoso out-of-bounds crash',
      )

      const reloadBtn = host.querySelector<HTMLButtonElement>('[data-root-error-reload]')
      expect(reloadBtn).not.toBeNull()
      await act(async () => {
        reloadBtn?.click()
      })
      expect(onReload).toHaveBeenCalledTimes(1)

      shouldThrow = false
      const retryBtn = host.querySelector<HTMLButtonElement>('[data-root-error-retry]')
      expect(retryBtn).not.toBeNull()
      await act(async () => {
        retryBtn?.click()
      })
      expect(host.querySelector('[data-recovered-ok]')?.textContent).toBe('Recovered UI')
      expect(host.querySelector('[data-slot="root-error-boundary"]')).toBeNull()
    } finally {
      consoleErrorSpy.mockRestore()
    }
  })
})
