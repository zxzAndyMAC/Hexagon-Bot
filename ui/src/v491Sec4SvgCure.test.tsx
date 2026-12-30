// V491-PREAUDIT-UI §4 (Scheme A) Regression Suite: INV-V49-SEC4-01..07
// - INV-V49-SEC4-01: Declarative SMIL <set begin="roundShape.click" end="triangleShape.click"/> renders in ArtifactSandboxFrame unstripped, 0 <img>
// - INV-V49-SEC4-02: CSS :target/:checked/<style>, <foreignObject>, <a>, <svg:script>, static <style> SVG all route to ArtifactSandboxFrame preserving ARTIFACT_SANDBOX_CSP
// - INV-V49-SEC4-03: Source B file-path .svg loads cleanly into ArtifactSandboxFrame with zero mode flip and clears cache / unmounts on collapse
// - INV-V49-SEC4-04: Single message HTML + SVG both active simultaneously (getActiveIds().length === 2, 0 eviction); 3rd card triggers LRU eviction
// - INV-V49-SEC4-05: Triple-validated { type: 'activity', channel } postMessage resets 30s idle hibernation AND refreshes entry.lastUsed; forged source/origin/channel rejected; injected 2000ms-throttled activity script cleans up on pagehide/unload
// - INV-V49-SEC4-06: Unified SVG preserves D16.3 (0ms collapse release + unmount, about:blank before token revoke, 800ms off-viewport grace, 30s idle -> 0 active frames + 1-click resume)
// - INV-V49-SEC4-07: Dark mode bare SVG white canvas + ☾ theme_sync hot-switch with zero iframe reload
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TimelineEntry } from '@hexagon/protocol-ts'
import '@/i18n'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import * as artifactCsp from '@/components/artifacts/artifactCsp'
import {
  ARTIFACT_IFRAME_SANDBOX,
  ARTIFACT_SANDBOX_CSP,
  buildSandboxedHtmlDocument,
} from '@/components/artifacts/artifactCsp'
import { ArtifactSandboxFrame } from '@/components/artifacts/ArtifactSandboxFrame'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import {
  INLINE_IDLE_HIBERNATE_MS,
  INLINE_OFFVIEWPORT_GRACE_MS,
  inlineArtifactPool,
  MAX_ACTIVE_INLINE_FRAMES,
  resetInlineArtifactPoolForTest,
} from '@/components/artifacts/inlineArtifactPool'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

type IoCallback = (entries: IntersectionObserverEntry[], observer: IntersectionObserver) => void
const ioRecords: Array<{
  rootMargin: string
  elements: Set<Element>
  cb: IoCallback
  trigger: (el: Element, isIntersecting: boolean) => void
}> = []

class MockIntersectionObserver implements IntersectionObserver {
  readonly root = null
  readonly rootMargin: string
  readonly scrollMargin = '0px'
  readonly thresholds = [0]
  private readonly record: (typeof ioRecords)[number]

  constructor(cb: IoCallback, opts?: IntersectionObserverInit) {
    this.rootMargin = opts?.rootMargin ?? '0px'
    this.record = {
      rootMargin: this.rootMargin,
      elements: new Set<Element>(),
      cb,
      trigger: (el, isIntersecting) => {
        cb([{ target: el, isIntersecting } as IntersectionObserverEntry], this)
      },
    }
    ioRecords.push(this.record)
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
  for (const inst of ioRecords) {
    if (inst.elements.has(el)) {
      inst.trigger(el, isIntersecting)
    }
  }
}

async function mountNode(node: ReactElement): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root!.unmount()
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

async function flushMicrotasks(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

function createTauriMockClient(overrides?: {
  readLocalPreviewFile?: ReturnType<typeof vi.fn>
}) {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  let stageSeq = 0
  const stagedDocs: string[] = []
  const stagedTokens: string[] = []
  const revokedTokens: string[] = []
  const stageArtifactPreview = vi.fn(async (htmlDoc: string) => {
    const token = `sec4-tok-${++stageSeq}`
    stagedDocs.push(htmlDoc)
    stagedTokens.push(token)
    return { url: `hex-artifact://localhost/${token}`, token }
  })
  const revokeArtifactPreview = vi.fn(async (token: string) => {
    revokedTokens.push(token)
  })
  const client = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
    mode: 'tauri' as const,
    stageArtifactPreview,
    revokeArtifactPreview,
    ...(overrides?.readLocalPreviewFile ? { readLocalPreviewFile: overrides.readLocalPreviewFile } : {}),
  })
  return { client, stagedDocs, stagedTokens, revokedTokens, stageArtifactPreview, revokeArtifactPreview }
}

const origIO = globalThis.IntersectionObserver

beforeEach(async () => {
  ioRecords.length = 0
  resetInlineArtifactPoolForTest()
  globalThis.IntersectionObserver = MockIntersectionObserver as unknown as typeof IntersectionObserver
  await i18n.changeLanguage('en')
  document.documentElement.dataset.theme = 'light'
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  resetInlineArtifactPoolForTest()
  globalThis.IntersectionObserver = origIO
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('V491-PREAUDIT-UI §4 (Scheme A): INV-V49-SEC4-01..07', () => {
  it('INV-V49-SEC4-01: declarative SMIL roundShape/triangleShape SVG renders in ArtifactSandboxFrame with <set> unstripped and 0 <img>', async () => {
    const { client, stagedDocs, stageArtifactPreview } = createTauriMockClient()
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const smilSvg = [
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200">',
      '  <circle id="roundShape" cx="100" cy="100" r="60" fill="#3b82f6">',
      '    <set attributeName="visibility" to="hidden" begin="roundShape.click" end="triangleShape.click"/>',
      '  </circle>',
      '  <polygon id="triangleShape" points="100,30 170,160 30,160" fill="#10b981" visibility="hidden">',
      '    <set attributeName="visibility" to="visible" begin="roundShape.click" end="triangleShape.click"/>',
      '  </polygon>',
      '</svg>',
    ].join('\n')

    const el = await mountNode(
      <InlineArtifactPreviewCard id="sec4-smil" kind="svg" content={smilSvg} title="SMIL Shape Toggle" />,
    )
    const card = el.querySelector('[data-slot="inline-artifact-card"]')!
    expect(card.getAttribute('data-inline-artifact-mode')).toBe('sandbox_iframe')

    await act(async () => {
      triggerIntersection(card, true)
    })
    await flushMicrotasks()

    const iframe = el.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')
    expect(iframe).not.toBeNull()
    expect(el.querySelectorAll('img')).toHaveLength(0)
    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
    expect(stagedDocs[0]).toContain('<circle id="roundShape"')
    expect(stagedDocs[0]).toContain(
      '<set attributeName="visibility" to="hidden" begin="roundShape.click" end="triangleShape.click"/>',
    )
    expect(stagedDocs[0]).toContain('<polygon id="triangleShape"')
    expect(stagedDocs[0]).toContain('visibility="hidden"')
  })

  it('INV-V49-SEC4-02: CSS :target/:checked/<style>, <foreignObject>, <a>, <svg:script>, and static <style> SVG all route through ArtifactSandboxFrame preserving ARTIFACT_SANDBOX_CSP', async () => {
    const { client, stagedDocs, stageArtifactPreview } = createTauriMockClient()
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const variants: Array<{ id: string; svg: string; mustContain: string[] }> = [
      {
        id: 'sec4-css-target',
        svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 80"><style>#tab2:target{fill:#2563eb;}input:checked+span{font-weight:700;}</style><a href="#tab2"><rect id="tab2" width="100" height="60"/></a></svg>',
        mustContain: ['#tab2:target', 'input:checked', '<style>', 'href="#tab2"'],
      },
      {
        id: 'sec4-foreign-object',
        svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 80"><foreignObject x="0" y="0" width="160" height="80"><div xmlns="http://www.w3.org/1999/xhtml"><input type="checkbox"/><span>Toggle</span></div></foreignObject></svg>',
        mustContain: ['<foreignObject', 'type="checkbox"'],
      },
      {
        id: 'sec4-anchor',
        svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><a href="https://example.com"><text x="10" y="24">Docs</text></a></svg>',
        mustContain: ['<a href="https://example.com">'],
      },
      {
        id: 'sec4-ns-script',
        svg: '<svg xmlns:svg="http://www.w3.org/2000/svg" viewBox="0 0 80 80"><svg:circle cx="40" cy="40" r="20"/><svg:script>window.__ns=1;</svg:script></svg>',
        mustContain: ['<svg:script>window.__ns=1;</svg:script>'],
      },
      {
        id: 'sec4-static-style',
        svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>.ring{stroke:#0f172a;fill:none;stroke-width:4;}</style><circle class="ring" cx="50" cy="50" r="35"/></svg>',
        mustContain: ['<style>.ring{stroke:#0f172a;fill:none;stroke-width:4;}</style>'],
      },
    ]

    for (let i = 0; i < variants.length; i += 1) {
      const v = variants[i]
      resetInlineArtifactPoolForTest()
      ioRecords.length = 0

      const el = await mountNode(
        <InlineArtifactPreviewCard id={v.id} kind="svg" content={v.svg} title={v.id} />,
      )
      const card = el.querySelector('[data-slot="inline-artifact-card"]')!
      expect(card.getAttribute('data-inline-artifact-mode')).toBe('sandbox_iframe')

      await act(async () => {
        triggerIntersection(card, true)
      })
      await flushMicrotasks()

      const iframe = el.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
      expect(iframe, `expected iframe for ${v.id}`).not.toBeNull()
      expect(iframe.getAttribute('sandbox')).toBe(ARTIFACT_IFRAME_SANDBOX)
      expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin')
      expect(iframe.getAttribute('referrerpolicy')).toBe('no-referrer')
      expect(el.querySelectorAll('img')).toHaveLength(0)

      const doc = stagedDocs[i]
      expect(doc).toContain(`content="${ARTIFACT_SANDBOX_CSP}"`)
      expect(doc).toContain("default-src 'none'")
      expect(doc).toContain("connect-src 'none'")
      for (const token of v.mustContain) {
        expect(doc, `${v.id} missing ${token}`).toContain(token)
      }
    }
    expect(stageArtifactPreview).toHaveBeenCalledTimes(variants.length)
  })

  it('INV-V49-SEC4-03: Source B file-path .svg loads cleanly into ArtifactSandboxFrame with zero mode flip and clears cache / unmounts on collapse', async () => {
    const smilFileSvg =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle id="dot" cx="50" cy="50" r="20"><set attributeName="r" to="35" begin="dot.click"/></circle></svg>'
    const readLocalPreviewFile = vi.fn(async () => ({
      file_name: 'shape.svg',
      display_path: '/tmp/shape.svg',
      content_utf8: smilFileSvg,
      byte_length: smilFileSvg.length,
    }))
    const { client, stagedDocs, revokedTokens } = createTauriMockClient({ readLocalPreviewFile })
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const el = await mountNode(
      <InlineArtifactPreviewCard id="sec4-srcb-svg" kind="svg" absPath="/tmp/shape.svg" title="shape.svg" />,
    )
    const card = el.querySelector('[data-slot="inline-artifact-card"]')!
    // Before load: already sandbox_iframe (zero mode flip before/after file fetch)
    expect(card.getAttribute('data-inline-artifact-mode')).toBe('sandbox_iframe')
    expect(el.querySelector('img')).toBeNull()

    await act(async () => {
      triggerIntersection(card, true)
    })
    await flushMicrotasks()

    expect(card.getAttribute('data-inline-artifact-mode')).toBe('sandbox_iframe')
    expect(readLocalPreviewFile).toHaveBeenCalledTimes(1)
    expect(el.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
    expect(el.querySelector('img')).toBeNull()
    expect(stagedDocs[0]).toContain('<set attributeName="r" to="35" begin="dot.click"/>')

    // Collapse -> 0ms unmount, pool release, token revoke, and Source B file cache cleared
    const collapseBtn = card.querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!
    await act(async () => {
      collapseBtn.click()
    })
    await flushMicrotasks()

    expect(card.getAttribute('data-inline-artifact-state')).toBe('collapsed')
    expect(card.querySelector('[data-inline-artifact-body-wrap]')).toBeNull()
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
    expect(revokedTokens).toContain('sec4-tok-1')

    // Re-expand + intersect -> re-fetches file from disk (proves Source B loadedContent cache was cleared on collapse)
    await act(async () => {
      collapseBtn.click()
    })
    await flushMicrotasks()
    await act(async () => {
      triggerIntersection(card, true)
    })
    await flushMicrotasks()

    expect(readLocalPreviewFile).toHaveBeenCalledTimes(2)
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
  })

  it('INV-V49-SEC4-04: single message HTML + SVG both active simultaneously (getActiveIds().length === 2, 0 eviction), while 3rd card triggers LRU eviction', async () => {
    expect(MAX_ACTIVE_INLINE_FRAMES).toBe(2)
    const { client, revokedTokens } = createTauriMockClient()
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const entry: TimelineEntry = {
      session_id: 'sess-sec4',
      seq: 1,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-sec4-dual',
        attempt_epoch: 1,
        bot_id: 'bot-architect',
        backend_id: 'claude-code',
        model_id: 'claude-sonnet',
        text: [
          '```html',
          '<div><h2>Dashboard</h2></div>',
          '```',
          '',
          '```svg',
          '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 80"><circle cx="40" cy="40" r="24"/></svg>',
          '```',
        ].join('\n'),
        tool_receipts: [],
        reasoning_summary: null,
        routing_rationale: null,
      },
    }

    const el = await mountNode(
      <div>
        <ChatMessageItem
          entry={entry}
          sessionId="sess-sec4"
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
        <InlineArtifactPreviewCard
          id="sec4-third-card"
          kind="svg"
          content='<svg viewBox="0 0 40 40"><rect width="40" height="40"/></svg>'
          title="Third Card"
        />
      </div>,
    )

    const msgCards = Array.from(el.querySelectorAll('article [data-slot="inline-artifact-card"]'))
    expect(msgCards).toHaveLength(2)
    expect(msgCards.map((c) => c.getAttribute('data-inline-artifact-kind'))).toEqual(['html', 'svg'])

    await act(async () => {
      triggerIntersection(msgCards[0], true)
      triggerIntersection(msgCards[1], true)
    })
    await flushMicrotasks()

    expect(inlineArtifactPool.getActiveIds()).toHaveLength(2)
    expect(el.querySelectorAll('[data-slot="artifact-sandbox-iframe"]')).toHaveLength(2)
    expect(revokedTokens).toHaveLength(0)

    // Activating a 3rd card evicts the LRU oldest (msgCards[0]) and revokes its staged token
    const thirdCard = el.querySelector('[data-inline-artifact-id="sec4-third-card"]')!
    await act(async () => {
      triggerIntersection(thirdCard, true)
    })
    await flushMicrotasks()

    expect(inlineArtifactPool.getActiveIds()).toHaveLength(2)
    expect(msgCards[0].getAttribute('data-inline-artifact-state')).toBe('hibernated')
    expect(inlineArtifactPool.getActiveIds()).toContain('sec4-third-card')
    expect(revokedTokens).toContain('sec4-tok-1')
  })

  it('INV-V49-SEC4-05: triple-validated activity postMessage resets 30s idle hibernation AND refreshes lastUsed; forged messages rejected; injected 2000ms-throttled activity reporter cleans up on pagehide/unload', async () => {
    vi.useFakeTimers()
    const { client, stageArtifactPreview } = createTauriMockClient()
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    // Part A: Verify injectedHead script behavior via isolated vm execution (2000ms throttle, events, cleanup)
    const testToken = 'sec4-vm-chan-1'
    const builtDoc = buildSandboxedHtmlDocument(
      '<svg viewBox="0 0 50 50"><circle cx="25" cy="25" r="10"/></svg>',
      testToken,
      { mode: 'light', tokens: {} },
    )
    const scriptMatch = /<script>([\s\S]*?)<\/script>/i.exec(builtDoc)
    expect(scriptMatch).not.toBeNull()
    const scriptCode = scriptMatch![1]

    const posted: Array<{ msg: unknown; targetOrigin: string }> = []
    const listeners = new Map<string, Array<{ fn: (...args: unknown[]) => void; opts: unknown }>>()
    const removed: Array<{ ev: string; opts: unknown }> = []
    let fakeNow = 10_000

    const mockWindow = {
      parent: {
        postMessage: (msg: unknown, targetOrigin: string) => {
          posted.push({ msg, targetOrigin })
        },
      },
      addEventListener: (ev: string, fn: (...args: unknown[]) => void, opts?: unknown) => {
        const list = listeners.get(ev) ?? []
        list.push({ fn, opts })
        listeners.set(ev, list)
      },
      removeEventListener: (ev: string, fn: (...args: unknown[]) => void, opts?: unknown) => {
        removed.push({ ev, opts })
        const list = listeners.get(ev) ?? []
        listeners.set(
          ev,
          list.filter((entry) => entry.fn !== fn),
        )
      },
    }
    const mockDocument = {
      documentElement: { setAttribute: () => {}, style: { setProperty: () => {} } },
      addEventListener: () => {},
    }
    const FakeDate = Object.assign(function FakeDate() {}, { now: () => fakeNow })
    const runInjected = new Function('window', 'document', 'Date', scriptCode) as (
      w: typeof mockWindow,
      d: typeof mockDocument,
      dt: typeof FakeDate,
    ) => void
    runInjected(mockWindow, mockDocument, FakeDate)

    // Verify script source also explicitly wires 2000ms throttle, capture+passive, and pagehide/unload cleanup
    expect(scriptCode).toContain("'pointerdown','keydown','wheel'")
    expect(scriptCode).toContain('2000')
    expect(scriptCode).toContain("type:'activity'")
    expect(scriptCode).toContain('pagehide')
    expect(scriptCode).toContain('unload')

    // Verify all 3 activity listeners registered with { passive: true, capture: true }
    for (const ev of ['pointerdown', 'keydown', 'wheel']) {
      const registered = listeners.get(ev) ?? []
      expect(registered, `listener for ${ev}`).toHaveLength(1)
      expect(registered[0].opts).toEqual({ passive: true, capture: true })
    }
    expect((listeners.get('pagehide') ?? []).length).toBeGreaterThanOrEqual(1)
    expect((listeners.get('unload') ?? []).length).toBeGreaterThanOrEqual(1)

    // First pointerdown fires immediately
    listeners.get('pointerdown')![0].fn()
    expect(posted).toEqual([{ msg: { channel: testToken, type: 'activity' }, targetOrigin: '*' }])

    // Within 2000ms (at +1999ms) keydown & wheel are throttled
    fakeNow += 1999
    listeners.get('keydown')![0].fn()
    listeners.get('wheel')![0].fn()
    expect(posted).toHaveLength(1)

    // At +2000ms keydown fires
    fakeNow += 1
    listeners.get('keydown')![0].fn()
    expect(posted).toHaveLength(2)
    expect(posted[1]).toEqual({ msg: { channel: testToken, type: 'activity' }, targetOrigin: '*' })

    // At +2000ms wheel fires
    fakeNow += 2000
    listeners.get('wheel')![0].fn()
    expect(posted).toHaveLength(3)

    // pagehide removes all 3 activity listeners (plus pagehide/unload)
    listeners.get('pagehide')![0].fn()
    for (const ev of ['pointerdown', 'keydown', 'wheel']) {
      expect(listeners.get(ev) ?? []).toHaveLength(0)
      expect(removed.some((r) => r.ev === ev && (r.opts as { capture?: boolean })?.capture === true)).toBe(true)
    }

    // Part B: End-to-end host message handling — triple validation, idle reset, LRU lastUsed refresh, and zero reload on callback churn
    let chanSeq = 0
    vi.spyOn(artifactCsp, 'generateChannelToken').mockImplementation(() => `sec4-ch-${++chanSeq}`)

    const el = await mountNode(
      <div>
        <InlineArtifactPreviewCard
          id="act-card-1"
          kind="svg"
          content='<svg viewBox="0 0 60 60"><circle cx="30" cy="30" r="20"/></svg>'
          title="Card 1"
        />
        <InlineArtifactPreviewCard
          id="act-card-2"
          kind="svg"
          content='<svg viewBox="0 0 60 60"><rect width="40" height="40"/></svg>'
          title="Card 2"
        />
        <InlineArtifactPreviewCard
          id="act-card-3"
          kind="svg"
          content='<svg viewBox="0 0 60 60"><polygon points="30,5 55,55 5,55"/></svg>'
          title="Card 3"
        />
      </div>,
    )

    const cards = Array.from(el.querySelectorAll('[data-slot="inline-artifact-card"]'))
    // Activate card 1 first, then card 2 (so card 1 is currently LRU oldest)
    await act(async () => {
      triggerIntersection(cards[0], true)
    })
    await flushMicrotasks()
    await act(async () => {
      triggerIntersection(cards[1], true)
    })
    await flushMicrotasks()

    const iframe1 = cards[0].querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    const iframe2 = cards[1].querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe1).not.toBeNull()
    expect(iframe2).not.toBeNull()

    // Mark both frames loaded so 8s load timeout does not fire
    await act(async () => {
      iframe1.dispatchEvent(new Event('load'))
      iframe2.dispatchEvent(new Event('load'))
    })

    const fakeWin1 = {} as Window
    const wrongWin = {} as Window
    Object.defineProperty(iframe1, 'contentWindow', { value: fakeWin1, configurable: true })

    // Advance 20s (10s left before 30s hibernation)
    await act(async () => {
      vi.advanceTimersByTime(20_000)
    })
    expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['act-card-1', 'act-card-2'])

    // Forged source, forged origin, and forged channel MUST be rejected (do not reset timer or refresh lastUsed)
    const noteActivitySpy = vi.spyOn(inlineArtifactPool, 'noteActivity')
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: wrongWin,
          origin: 'null',
          data: { channel: 'sec4-ch-1', type: 'activity' },
        }),
      )
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin1,
          origin: 'https://evil.example',
          data: { channel: 'sec4-ch-1', type: 'activity' },
        }),
      )
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin1,
          origin: 'null',
          data: { channel: 'wrong-channel', type: 'activity' },
        }),
      )
    })
    expect(noteActivitySpy).not.toHaveBeenCalled()

    // Valid triple-verified activity from card 1 resets 30s idle timer AND updates card 1's lastUsed > card 2!
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin1,
          origin: 'null',
          data: { channel: 'sec4-ch-1', type: 'activity' },
        }),
      )
    })
    expect(noteActivitySpy).toHaveBeenCalledWith('act-card-1')

    // Advance 15s (total 35s since initial activation, 15s since card-1 activity): STILL ACTIVE because timer reset!
    await act(async () => {
      vi.advanceTimersByTime(15_000)
    })
    expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['act-card-1', 'act-card-2'])

    // Activate card 3 -> because card 1's lastUsed was refreshed by activity, card 2 (NOT card 1!) is evicted!
    await act(async () => {
      triggerIntersection(cards[2], true)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['act-card-1', 'act-card-3'])
    expect(cards[1].getAttribute('data-inline-artifact-state')).toBe('hibernated')
    expect(cards[0].getAttribute('data-inline-artifact-state')).not.toBe('hibernated')

    // Mark card 3 loaded, then advance full 30s with no activity -> all frames hibernate to 0
    const iframe3 = cards[2].querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    await act(async () => {
      iframe3.dispatchEvent(new Event('load'))
      vi.advanceTimersByTime(INLINE_IDLE_HIBERNATE_MS + 50)
    })
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)

    // Verify changing onActivity inline callback identity on ArtifactSandboxFrame does NOT reload or restage iframe
    stageArtifactPreview.mockClear()
    const onActA = vi.fn()
    const onActB = vi.fn()
    const frameHost = await mountNode(
      <ArtifactSandboxFrame
        content="<p>stable</p>"
        revision={1}
        title="Stable"
        viewportMode="desktop"
        isResizing={false}
        onFallback={() => {}}
        onExportRequest={() => {}}
        onActivity={onActA}
      />,
    )
    await flushMicrotasks()
    const stableIframe = frameHost.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)

    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <ArtifactSandboxFrame
            content="<p>stable</p>"
            revision={1}
            title="Stable"
            viewportMode="desktop"
            isResizing={false}
            onFallback={() => {}}
            onExportRequest={() => {}}
            onActivity={onActB}
          />
        </TooltipProvider>,
      )
    })
    await flushMicrotasks()
    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
    expect(frameHost.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBe(stableIframe)

    const stableWin = {} as Window
    Object.defineProperty(stableIframe, 'contentWindow', { value: stableWin, configurable: true })
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: stableWin,
          origin: 'null',
          data: { channel: `sec4-ch-${chanSeq}`, type: 'activity' },
        }),
      )
    })
    expect(onActA).not.toHaveBeenCalled()
    expect(onActB).toHaveBeenCalledTimes(1)
  })

  it('INV-V49-SEC4-06: unified SVG preserves D16.3 (0ms collapse release + unmount, about:blank before token revoke, 800ms off-viewport grace, 30s idle -> 0 active + 1-click resume)', async () => {
    vi.useFakeTimers()
    expect(INLINE_OFFVIEWPORT_GRACE_MS).toBe(800)
    expect(INLINE_IDLE_HIBERNATE_MS).toBe(30_000)

    const teardownOrder: string[] = []
    const demo = new DemoTransport({ streamDelayMs: 0 })
    let seq = 0
    const client = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      stageArtifactPreview: vi.fn(async () => {
        const token = `d163-tok-${++seq}`
        return { url: `hex-artifact://localhost/${token}`, token }
      }),
      revokeArtifactPreview: vi.fn(async (token: string) => {
        teardownOrder.push(`revoke:${token}`)
      }),
    })
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const plainSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="10" y="10" width="80" height="80"/></svg>'
    const el = await mountNode(
      <InlineArtifactPreviewCard id="sec4-d163-svg" kind="svg" content={plainSvg} title="D16.3 SVG" />,
    )
    expect(ioRecords.some((r) => r.rootMargin === '40px 0px')).toBe(true)

    const card = el.querySelector('[data-slot="inline-artifact-card"]')!
    await act(async () => {
      triggerIntersection(card, true)
    })
    await flushMicrotasks()

    const iframe = card.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe).not.toBeNull()
    await act(async () => {
      iframe.dispatchEvent(new Event('load'))
    })

    // 1. 800ms off-viewport grace: still active at 799ms, hibernated after 800ms
    await act(async () => {
      triggerIntersection(card, false)
      vi.advanceTimersByTime(799)
    })
    expect(inlineArtifactPool.getActiveIds()).toEqual(['sec4-d163-svg'])
    await act(async () => {
      vi.advanceTimersByTime(10)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
    expect(card.getAttribute('data-inline-artifact-state')).toBe('hibernated')

    // 2. 1-click resume restores SVG iframe
    await act(async () => {
      card.querySelector<HTMLButtonElement>('[data-inline-artifact-resume]')!.click()
    })
    await flushMicrotasks()
    const resumedIframe = card.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(resumedIframe).not.toBeNull()
    await act(async () => {
      resumedIframe.dispatchEvent(new Event('load'))
    })

    // 3. 30s idle -> 0 active frames + 1-click resume
    await act(async () => {
      vi.advanceTimersByTime(INLINE_IDLE_HIBERNATE_MS + 50)
    })
    await flushMicrotasks()
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()

    await act(async () => {
      card.querySelector<HTMLButtonElement>('[data-inline-artifact-resume]')!.click()
    })
    await flushMicrotasks()
    const iframeBeforeCollapse = card.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframeBeforeCollapse).not.toBeNull()

    // 4. 0ms collapse sets iframe.src = 'about:blank' BEFORE revokeArtifactPreview, unmounts body & releases pool
    teardownOrder.length = 0
    const origDesc = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'src')
    Object.defineProperty(iframeBeforeCollapse, 'src', {
      configurable: true,
      get: () => origDesc?.get?.call(iframeBeforeCollapse) ?? '',
      set: (val: string) => {
        teardownOrder.push(`src:${val}`)
        origDesc?.set?.call(iframeBeforeCollapse, val)
      },
    })

    await act(async () => {
      card.querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!.click()
    })
    await flushMicrotasks()

    expect(card.getAttribute('data-inline-artifact-state')).toBe('collapsed')
    expect(card.querySelector('[data-inline-artifact-body-wrap]')).toBeNull()
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
    expect(teardownOrder.indexOf('src:about:blank')).toBeGreaterThanOrEqual(0)
    expect(teardownOrder.indexOf('revoke:d163-tok-3')).toBeGreaterThan(
      teardownOrder.indexOf('src:about:blank'),
    )
  })

  it('INV-V49-SEC4-07: dark mode bare SVG white canvas + ☾ theme_sync hot-switch with zero iframe reload', async () => {
    const { client, stageArtifactPreview } = createTauriMockClient()
    await act(async () => {
      await useAppStore.getState().setClient(client)
    })

    const fixedChannel = 'sec4-theme-ch'
    vi.spyOn(artifactCsp, 'generateChannelToken').mockReturnValue(fixedChannel)
    document.documentElement.dataset.theme = 'dark'

    const bareSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M10 10 L90 90" stroke="#111"/></svg>'
    const el = await mountNode(
      <InlineArtifactPreviewCard id="sec4-dark-svg" kind="svg" content={bareSvg} title="Bare SVG" />,
    )
    const card = el.querySelector('[data-slot="inline-artifact-card"]')!
    await act(async () => {
      triggerIntersection(card, true)
    })
    await flushMicrotasks()

    const iframe = card.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe).not.toBeNull()
    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
    expect(iframe.className).toContain('bg-white/95')

    const postedToFrame: Array<{ msg: Record<string, unknown>; targetOrigin: string }> = []
    const mockFrameWin = {
      postMessage: (msg: Record<string, unknown>, targetOrigin: string) => {
        postedToFrame.push({ msg, targetOrigin })
      },
    } as unknown as Window
    Object.defineProperty(iframe, 'contentWindow', { value: mockFrameWin, configurable: true })

    // Click ☾ toggle -> hot-switches theme_sync via postMessage to dark with ZERO iframe reload/restage
    const toggleBtn = card.querySelector<HTMLButtonElement>('[data-inline-artifact-canvas-toggle]')!
    expect(toggleBtn).not.toBeNull()
    await act(async () => {
      toggleBtn.click()
    })
    await flushMicrotasks()

    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBe(iframe)
    expect(iframe.className).not.toContain('bg-white/95')
    expect(postedToFrame).toHaveLength(1)
    expect(postedToFrame[0].msg).toMatchObject({
      channel: fixedChannel,
      type: 'theme_sync',
      mode: 'dark',
    })

    // Click toggle again -> switches back to white canvas (#ffffff) via theme_sync with ZERO reload
    await act(async () => {
      toggleBtn.click()
    })
    await flushMicrotasks()

    expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
    expect(card.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBe(iframe)
    expect(iframe.className).toContain('bg-white/95')
    expect(postedToFrame).toHaveLength(2)
    expect(postedToFrame[1].msg).toMatchObject({
      channel: fixedChannel,
      type: 'theme_sync',
      mode: 'light',
      tokens: expect.objectContaining({ '--surface': '#ffffff', '--ink': '#18181b' }),
    })
  })
})
