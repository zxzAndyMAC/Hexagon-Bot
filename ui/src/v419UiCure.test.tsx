// V419 UI Cure Regression Suite (`V418 §1 + §4 + §6 + §7B + §7C` + `4.19.0` Governance):
// - INV-V418-SEC1-08: Historical failed-command xcrun/Seatbelt noise & /Volumes + /Users + /private/var/folders
//   scrubbing (multi-line & space-collapsed single-line, sole-error preservation) + 7-locale SchemaRejected/PolicyDenied audit.
// - INV-V418-SEC4-04: BrowserCuaSidecar drag preview rAF coalescing (120 pointermoves -> <= 1 state flush/rAF,
//   full endpoint-preserving <= 64 downsampled polyline on pointerup, clean cancel on pointerup/pointercancel/unmount).
// - INV-V418-SEC6-01..03: Jump-to-bottom pill reliability across streaming cross-repo & settled same-repo same-mount
//   resetKey switches, negative at-bottom control, warm-start/remount parity, virtualized Entry Point 3, and
//   SplitChatPane standalone highlightedSeq jump + cold-load anchor preservation.
// - INV-V418-SEC7B: GroupTaskDetailPane "Forced close — " audit comment & canonical 'User'/'System' author localization.
// - INV-V418-SEC7C: WorkspaceSetPanel pending linked-repo draft guard (block save, alert + hint + token ring, clear/add flows).
// - 4.19.0 Governance: version parity, 7x3,236 locale symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks,
//   0 raw dismiss-key leaks, store.ts === 4276L.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  Bot,
  GroupTask,
  GroupTaskComment,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import { frameCssDimensions } from '@/lib/browserViewport'
import {
  extractToolExitCode,
  localizePolicyDeniedDetail,
  localizeToolReceiptSummary,
  matchSystemRejectionMessage,
} from '@/lib/formatProtocolError'
import {
  clearPersistedSessionScrollAnchors,
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ScrollToBottomPill } from '@/components/chat/ScrollToBottomPill'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { GroupTaskDetailPane, formatTaskCommentBody } from '@/components/chat/GroupTaskDetailPane'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { WorkspaceSetPanel } from '@/components/views/WorkspaceSetPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const
type LocaleCode = keyof typeof ALL_LOCALES
const LATIN_LOCALES = ['en', 'es', 'fr', 'pt'] as const
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') out[next] = v
    else if (v && typeof v === 'object') Object.assign(out, flattenKeys(v, next))
  }
  return out
}

function extractPlaceholders(str: string): string[] {
  return [...str.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]!).sort()
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: string, enc: string) => string
  }
  const url = new URL(relPath, import.meta.url)
  return fsMod.readFileSync(url.pathname, 'utf8')
}

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
  if (root) {
    const r = root
    root = null
    await act(async () => {
      r.unmount()
    })
  }
  if (container) {
    container.remove()
    container = null
  }
}

async function flushMicrotasks(rounds = 6): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

async function setupDemoStore(lang: LocaleCode = 'zh-CN'): Promise<{ demo: DemoTransport }> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await i18n.changeLanguage(lang)
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return { demo }
}

function makePointerEvent(
  type: string,
  init: { pointerId: number; button: number; clientX: number; clientY: number },
): Event {
  const ev = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    button: init.button,
    clientX: init.clientX,
    clientY: init.clientY,
  })
  Object.defineProperty(ev, 'pointerId', { value: init.pointerId })
  return ev
}

function setNativeInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function makeTimelineEntry(sessionId: string, seq: number, text: string): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: 1_770_000_000_000 + seq * 1000,
    kind:
      seq % 2 === 1
        ? {
            kind: 'user_message',
            text,
            attachments: [],
            mentions: [],
          }
        : {
            kind: 'assistant_message',
            turn_id: `turn-${seq}`,
            attempt_epoch: 1,
            bot_id: 'bot-demo',
            backend_id: 'demo-claude',
            model_id: 'claude-sonnet',
            text,
            tool_receipts: [],
          },
  }
}

beforeEach(async () => {
  clearPersistedSessionScrollAnchors()
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
})

afterEach(async () => {
  await unmountNode()
  vi.restoreAllMocks()
  vi.useRealTimers()
  clearPersistedSessionScrollAnchors()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

// ---------------------------------------------------------------------------
// Group 1 — V418 §1 (`INV-V418-SEC1-08`)
// ---------------------------------------------------------------------------
describe('V419 Group 1 (V418 §1): Historical Failed-Command Receipt Noise/Path Scrubbing & Permission-Denial Audit', () => {
  it('INV-V418-SEC1-08: strips macOS xcrun/Seatbelt chatter (multi-line & space-collapsed), scrubs /Volumes + /Users + /private/var/folders, preserves sole errors & exit_code=128 badge, and passes 7-locale SchemaRejected/PolicyDenied audit', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    // 1. Multi-line historical SQLite receipt with xcrun noise + blank line + /Volumes/.../.git/index.lock
    const multiLineRaw = [
      'Native command failed (exit_code=128): 2027-01-02 xcrun[912:1] DARWIN_USER_CACHE_DIR unavailable',
      'Error Domain=NSPOSIXErrorDomain Code=5 "Input/output error" UserInfo={NSFilePath=/private/var/folders/ab/cdef0123/C/com.apple.developer.command-line-tools/xcrun_db}',
      '',
      "fatal: Unable to create '/Volumes/HexagonBuildCache/dogfood-projects/run418/tide-lab/.git/index.lock': Operation not permitted",
    ].join('\n')

    expect(extractToolExitCode(multiLineRaw)).toBe(128)
    const multiLineOut = localizeToolReceiptSummary(multiLineRaw, {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(multiLineOut).toBe(
      "fatal: Unable to create '<workspace>/.git/index.lock': Operation not permitted",
    )
    expect(multiLineOut).not.toContain('DARWIN_USER_CACHE_DIR')
    expect(multiLineOut).not.toContain('NSPOSIXErrorDomain')
    expect(multiLineOut).not.toContain('/Volumes/')
    expect(multiLineOut).not.toContain('HexagonBuildCache')

    // 2. Space-collapsed single-line historical SQLite receipt
    const singleLineRaw =
      'Native command failed (exit_code=128): ... DARWIN_USER_CACHE_DIR ... Error Domain=NSPOSIXErrorDomain Code=5 "Input/output error" UserInfo={NSFilePath=/var/folders/xy/z123/C/com.apple.developer.command-line-tools/xcrun_db} fatal: Unable to create \'/Volumes/HexagonBuildCache/dogfood-projects/run418/tide-lab/.git/index.lock\': Operation not permitted'
    const singleLineOut = localizeToolReceiptSummary(singleLineRaw, {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(singleLineOut).toBe(
      "fatal: Unable to create '<workspace>/.git/index.lock': Operation not permitted",
    )

    // 3. RichToolReceiptCard preserves exit code 128 badge while hiding xcrun chatter & host volume path
    const receipt: ToolReceiptSummary = {
      call_id: 'call-v418-sec1-ax76',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: singleLineRaw,
      affected_target: 'git add -- physics.js',
      payload: null,
    }
    const cardEl = await mountNode(
      <RichToolReceiptCard receipt={receipt} turnId="turn-v418-ax76" sessionId="sess-v418-ax76" />,
    )
    const cardText = cardEl.textContent ?? ''
    expect(cardText).toContain('执行失败（退出码 128）')
    expect(cardText).toContain("fatal: Unable to create '<workspace>/.git/index.lock': Operation not permitted")
    expect(cardText).not.toContain('DARWIN_USER_CACHE_DIR')
    expect(cardText).not.toContain('NSPOSIXErrorDomain')
    expect(cardText).not.toContain('HexagonBuildCache')

    // 4. Defensive /Users/<user>/... and /private/var/folders/... scrubbing
    const hostPathsRaw =
      'Native command failed (exit_code=1): error: open /Users/alice/work/tide-lab/app.js using /private/var/folders/aa/bb/T/hex.sock and /Volumes/BuildDisk/proj/out.txt failed'
    const hostPathsOut = localizeToolReceiptSummary(hostPathsRaw, {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(hostPathsOut).toContain('<home>/work/tide-lab/app.js')
    expect(hostPathsOut).toContain('<tmp>/hex.sock')
    expect(hostPathsOut).toContain('<workspace>/out.txt')
    expect(hostPathsOut).not.toContain('alice')
    expect(hostPathsOut).not.toContain('/private/var/folders')
    expect(hostPathsOut).not.toContain('BuildDisk')

    // 5. Sole-error preservation: receipt with ONLY xcrun noise MUST NOT be swallowed, still scrubs /private/var/folders
    const soleNoiseRaw =
      'Native command failed (exit_code=128): xcrun: error: DARWIN_USER_CACHE_DIR Error Domain=NSPOSIXErrorDomain Code=5 /private/var/folders/ab/cd/C/com.apple.developer.command-line-tools/xcrun_db'
    const soleNoiseOut = localizeToolReceiptSummary(soleNoiseRaw, {
      failed: true,
      omitExitCodePrefix: true,
    })
    expect(soleNoiseOut.length).toBeGreaterThan(0)
    expect(soleNoiseOut).not.toBe(zhCnLocale.toolCard.noCommandOutput)
    expect(soleNoiseOut).toContain('<tmp>/com.apple.developer.command-line-tools/xcrun_db')
    expect(soleNoiseOut).not.toContain('/private/var/folders')

    // 6. 7-locale audit of SchemaRejected & PolicyDenied next-step guidance (0 raw codes / 0 host paths)
    const rawCodeLeakRe =
      /SchemaRejected|PolicyDenied|policy_hard_refusal|validation_failed|-32\d{3}|\/Users\/|\/Volumes\/|\/private\/var/i
    const policyReasons = [
      'Workspace permission boundary',
      'Read-only linked workspace',
      'Invalid scope, escalation or read-only mode',
      'Only workspace reads can be granted',
      'Unknown future reason from daemon /Volumes/Secret/repo',
    ]
    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const schemaRes = matchSystemRejectionMessage('native_permission_denied: SchemaRejected: native')
      expect(schemaRes, `${locale} SchemaRejected`).not.toBeNull()
      expect(schemaRes!.title).toBe(ALL_LOCALES[locale].errors.schemaRejectedGenericTitle)
      expect(schemaRes!.reason).toBe(ALL_LOCALES[locale].errors.schemaRejectedHint)
      expect(rawCodeLeakRe.test(`${schemaRes!.title} ${schemaRes!.reason}`)).toBe(false)

      for (const rawDetail of policyReasons) {
        const policyRes = matchSystemRejectionMessage(`native_permission_denied: PolicyDenied: ${rawDetail}`, {
          workspaceBound: true,
          effectivePermissionMode: 'workspace_auto',
        })
        expect(policyRes, `${locale} PolicyDenied(${rawDetail})`).not.toBeNull()
        expect(policyRes!.title).toBe(ALL_LOCALES[locale].errors.policyDeniedTitle)
        expect(policyRes!.reason.trim().length).toBeGreaterThan(0)
        expect(rawCodeLeakRe.test(`${policyRes!.title} ${policyRes!.reason}`)).toBe(false)
        expect(policyRes!.reason).not.toContain('Secret')

        const directDetail = localizePolicyDeniedDetail(rawDetail, {
          workspaceBound: true,
          effectivePermissionMode: 'workspace_auto',
        })
        expect(rawCodeLeakRe.test(directDetail)).toBe(false)
      }
    }
  })
})

// ---------------------------------------------------------------------------
// Group 2 — V418 §4 (`INV-V418-SEC4-04`)
// ---------------------------------------------------------------------------
describe('V419 Group 2 (V418 §4): BrowserCuaSidecar Drag Preview rAF Coalescing', () => {
  it('INV-V418-SEC4-04: coalesces 120 pointermove events to <= 1 rAF state flush while preserving full <= 64 endpoint-retaining polyline on pointerup, and cancels pending rAF on pointercancel & unmount', async () => {
    const { demo } = await setupDemoStore('zh-CN')
    const cmdSpy = vi.spyOn(demo, 'command')

    const el = await mountNode(<BrowserCuaSidecar isVisible />)
    await flushMicrotasks(10)

    const overlay = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
    expect(overlay).not.toBeNull()
    const dims = frameCssDimensions(useAppStore.getState().browserFrame)
    vi.spyOn(overlay, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: dims.width,
      bottom: dims.height,
      width: dims.width,
      height: dims.height,
      toJSON: () => ({}),
    })

    // Controlled rAF queue for deterministic coalescing assertion
    let nextRafId = 1
    const pendingRafs = new Map<number, FrameRequestCallback>()
    const rafSpy = vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((cb) => {
      const id = nextRafId++
      pendingRafs.set(id, cb)
      return id
    })
    const cancelRafSpy = vi.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation((id) => {
      pendingRafs.delete(id)
    })

    cmdSpy.mockClear()
    rafSpy.mockClear()
    cancelRafSpy.mockClear()

    // 1. Fire pointerdown + 120 distinct pointermoves before a single rAF ticks
    await act(async () => {
      overlay.dispatchEvent(
        makePointerEvent('pointerdown', { pointerId: 21, button: 0, clientX: 100, clientY: 200 }),
      )
      for (let i = 1; i <= 120; i += 1) {
        overlay.dispatchEvent(
          makePointerEvent('pointermove', {
            pointerId: 21,
            button: 0,
            clientX: 100 + i * 2,
            clientY: 200,
          }),
        )
      }
    })

    // Only ONE rAF should have been scheduled across all 120 pointermove events!
    expect(rafSpy).toHaveBeenCalledTimes(1)
    expect(pendingRafs.size).toBe(1)
    // Preview polyline has not flushed before rAF fires
    expect(el.querySelector('[data-live-drag-preview]')).toBeNull()

    // Flush that single rAF -> preview renders all collected overlay points in 1 React state flush
    await act(async () => {
      const entries = [...pendingRafs.entries()]
      pendingRafs.clear()
      for (const [, cb] of entries) cb(16)
    })
    const preview = el.querySelector<SVGPolylineElement>('[data-live-drag-preview]')
    expect(preview).not.toBeNull()
    const previewCoords = (preview!.getAttribute('points') ?? '').trim().split(/\s+/).filter(Boolean)
    expect(previewCoords.length).toBeGreaterThanOrEqual(100)

    // Schedule another move (queues 1 pending rAF), then pointerup -> cancels pending rAF and dispatches full polyline
    await act(async () => {
      overlay.dispatchEvent(
        makePointerEvent('pointermove', { pointerId: 21, button: 0, clientX: 360, clientY: 200 }),
      )
      expect(pendingRafs.size).toBe(1)
      overlay.dispatchEvent(
        makePointerEvent('pointerup', { pointerId: 21, button: 0, clientX: 380, clientY: 200 }),
      )
    })
    await flushMicrotasks()

    expect(cancelRafSpy).toHaveBeenCalled()
    expect(pendingRafs.size).toBe(0)
    expect(el.querySelector('[data-live-drag-preview]')).toBeNull()

    const dragCalls = cmdSpy.mock.calls.filter(
      ([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'drag',
    )
    expect(dragCalls).toHaveLength(1)
    const dragAction = dragCalls[0]![0]
    if (dragAction.op === 'dispatch_browser_input' && dragAction.action.kind === 'drag') {
      expect(dragAction.action.points.length).toBeGreaterThanOrEqual(2)
      expect(dragAction.action.points.length).toBeLessThanOrEqual(64)
      expect(Math.floor(dragAction.action.points[0]!.x ?? -1)).toBe(100)
      expect(Math.floor(dragAction.action.points[dragAction.action.points.length - 1]!.x ?? -1)).toBe(380)
    }

    // 2. pointercancel cancels pending rAF with 0 drag RPCs
    cmdSpy.mockClear()
    cancelRafSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(
        makePointerEvent('pointerdown', { pointerId: 22, button: 0, clientX: 150, clientY: 220 }),
      )
      overlay.dispatchEvent(
        makePointerEvent('pointermove', { pointerId: 22, button: 0, clientX: 210, clientY: 220 }),
      )
      expect(pendingRafs.size).toBe(1)
      overlay.dispatchEvent(
        makePointerEvent('pointercancel', { pointerId: 22, button: 0, clientX: 210, clientY: 220 }),
      )
    })
    expect(cancelRafSpy).toHaveBeenCalled()
    expect(pendingRafs.size).toBe(0)
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'drag'),
    ).toHaveLength(0)

    // 3. Unmount while a rAF is still pending cancels cleanly with zero post-unmount setState warnings
    cancelRafSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(
        makePointerEvent('pointerdown', { pointerId: 23, button: 0, clientX: 160, clientY: 220 }),
      )
      overlay.dispatchEvent(
        makePointerEvent('pointermove', { pointerId: 23, button: 0, clientX: 230, clientY: 220 }),
      )
      expect(pendingRafs.size).toBe(1)
    })
    await unmountNode()
    expect(cancelRafSpy).toHaveBeenCalled()
    expect(pendingRafs.size).toBe(0)
  })
})

// ---------------------------------------------------------------------------
// Group 3 — V418 §6 (`INV-V418-SEC6-01..03`)
// ---------------------------------------------------------------------------
describe('V419 Group 3 (V418 §6): Jump-to-Bottom Pill Parity on Same/Cross-Repo Non-Bottom Switches & D85 Siblings', () => {
  function StickHost({
    sid,
    tick,
    isStreaming,
    awaitingLiveHydration = false,
    virtualized = false,
    suppressAutoBottom = false,
    scrollHeightPx = 3000,
    clientHeightPx = 500,
  }: {
    sid: string | null
    tick: number
    isStreaming: boolean
    awaitingLiveHydration?: boolean
    virtualized?: boolean
    suppressAutoBottom?: boolean
    scrollHeightPx?: number
    clientHeightPx?: number
  }) {
    const { scrollRef, isAtBottom, showScrollButton, hasNewContent, onScroll, onWheel, scrollToBottom } =
      useStickToBottom([sid, tick, isStreaming], 48, sid, suppressAutoBottom, awaitingLiveHydration)

    return (
      <div data-host-sid={sid ?? 'none'} data-is-at-bottom={String(isAtBottom)}>
        <div
          ref={(node) => {
            scrollRef.current = node
            if (node) {
              Object.defineProperty(node, 'scrollHeight', {
                get: () => scrollHeightPx,
                configurable: true,
              })
              Object.defineProperty(node, 'clientHeight', {
                get: () => clientHeightPx,
                configurable: true,
              })
            }
          }}
          data-slot="chat-scroll-region"
          onScroll={onScroll}
          onWheel={onWheel}
        >
          {virtualized ? <div data-virtualized="true" /> : <div data-entry-seq="2">Table 05 / Table 17</div>}
        </div>
        <ScrollToBottomPill
          visible={showScrollButton && Boolean(sid)}
          hasNewContent={hasNewContent}
          isStreaming={isStreaming}
          onClick={scrollToBottom}
        />
      </div>
    )
  }

  it('INV-V418-SEC6-01: cross-repo streaming same-mount resetKey return to Table 05 keeps pill mounted across restore & 5 streaming ticks without manual scroll', async () => {
    vi.useFakeTimers()
    const sidL = 'sess-v419-lecture-stream'
    const sidS = 'sess-v419-other-repo'

    // 1. Start on L (streaming), scroll up to Table 05 (scrollTop = 740)
    const el = await mountNode(<StickHost sid={sidL} tick={1} isStreaming scrollHeightPx={3200} />)
    const region = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!

    await act(async () => {
      region.dispatchEvent(new WheelEvent('wheel', { deltaY: -80, bubbles: true }))
      region.scrollTop = 740
      region.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    expect(getSessionScrollAnchor(sidL)?.isAtBottom).toBe(false)

    // 2. Switch same-mount to scrolled-at-bottom cross-repo session S (scrollTop > 0, pill unmounted)
    await mountNode(<StickHost sid={sidS} tick={1} isStreaming={false} scrollHeightPx={1800} />)
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
    expect(region.scrollTop).toBeGreaterThan(0)

    // 3. Switch same-mount BACK to streaming L (first awaitingLiveHydration=true with short parked height, then hydrated)
    await mountNode(
      <StickHost
        sid={sidL}
        tick={2}
        isStreaming
        awaitingLiveHydration
        scrollHeightPx={400}
      />,
    )
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()

    // Replay arrives -> height expands to 3400, awaitingLiveHydration -> false, advance 3 rAFs to settle Phase C
    await mountNode(
      <StickHost
        sid={sidL}
        tick={3}
        isStreaming
        awaitingLiveHydration={false}
        scrollHeightPx={3400}
      />,
    )
    await act(async () => {
      vi.advanceTimersByTime(100)
    })

    // ZERO manual scroll/wheel events: scrollTop restored within +-2px AND pill visible with data-has-new-content="true"
    expect(Math.abs(region.scrollTop - 740)).toBeLessThanOrEqual(2)
    let pill = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')
    expect(pill).not.toBeNull()
    expect(pill!.getAttribute('data-has-new-content')).toBe('true')
    expect(pill!.getAttribute('aria-label')).toBe(zhCnLocale.chat.scrollToLatest)

    // 4. Five subsequent streaming ticks -> pill stays visible and scrollTop stays pinned at 740
    for (let t = 4; t <= 8; t += 1) {
      await mountNode(
        <StickHost
          sid={sidL}
          tick={t}
          isStreaming
          awaitingLiveHydration={false}
          scrollHeightPx={3400 + (t - 3) * 160}
        />,
      )
      pill = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')
      expect(pill, `streaming tick ${t}`).not.toBeNull()
      expect(pill!.getAttribute('data-has-new-content')).toBe('true')
      expect(Math.abs(region.scrollTop - 740)).toBeLessThanOrEqual(2)
    }

    // 5. Clicking pill scrolls to bottom and unmounts pill
    await act(async () => {
      pill!.click()
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
  })

  it('INV-V418-SEC6-02: same-repo settled LRU return to Table 17 restores pill without manual scroll, and at-bottom negative control stays null', async () => {
    vi.useFakeTimers()
    const sidL = 'sess-v419-settled-lecture'
    const sidQ = 'sess-v419-same-repo-queue'

    recordSessionScrollAnchor(
      sidL,
      { scrollTop: 1120, isAtBottom: false, topIndex: null, topSeq: null, hasNewContent: false },
      { immediate: true },
    )
    recordSessionScrollAnchor(sidQ, { scrollTop: 1300, isAtBottom: true }, { immediate: true })

    // Start on settled at-bottom session Q (scrollTop > 0, pill null)
    const el = await mountNode(<StickHost sid={sidQ} tick={1} isStreaming={false} scrollHeightPx={1800} />)
    const region = el.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
    expect(region.scrollTop).toBeGreaterThan(0)

    // Switch same-mount to L (settled LRU hit -> immediate restore)
    await mountNode(<StickHost sid={sidL} tick={1} isStreaming={false} scrollHeightPx={3200} />)
    await act(async () => {
      vi.advanceTimersByTime(100)
    })

    expect(Math.abs(region.scrollTop - 1120)).toBeLessThanOrEqual(2)
    const pill = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')
    expect(pill).not.toBeNull()
    expect(pill!.getAttribute('aria-label')).toBe(zhCnLocale.chat.scrollToBottom)
    expect(pill!.getAttribute('title')).toBe(zhCnLocale.chat.scrollToBottom)

    // Negative control: switching back to at-bottom Q keeps pill strictly null
    await mountNode(<StickHost sid={sidQ} tick={2} isStreaming={false} scrollHeightPx={1800} />)
    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    expect(el.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
    expect(el.querySelector('[data-host-sid]')?.getAttribute('data-is-at-bottom')).toBe('true')
  })

  it('INV-V418-SEC6-03: warm-start/Hiring remount parity, virtualized Entry Point 3, and SplitChatPane highlightedSeq jump + cold-load anchor guard', async () => {
    vi.useFakeTimers()
    const sidL = 'sess-v419-remount-parity'
    recordSessionScrollAnchor(
      sidL,
      { scrollTop: 960, isAtBottom: false, topIndex: null, topSeq: null, hasNewContent: false },
      { immediate: true },
    )

    // (a1) Hiring return (fresh mount directly on sidL)
    const el1 = await mountNode(<StickHost sid={sidL} tick={1} isStreaming={false} scrollHeightPx={3000} />)
    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    const reg1 = el1.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    expect(Math.abs(reg1.scrollTop - 960)).toBeLessThanOrEqual(2)
    expect(el1.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    await unmountNode()

    // (a2) Warm start (null -> sidL)
    const el2 = await mountNode(<StickHost sid={null} tick={0} isStreaming={false} scrollHeightPx={500} />)
    expect(el2.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
    await mountNode(<StickHost sid={sidL} tick={1} isStreaming={false} scrollHeightPx={3000} />)
    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    const reg2 = el2.querySelector<HTMLDivElement>('[data-slot="chat-scroll-region"]')!
    expect(Math.abs(reg2.scrollTop - 960)).toBeLessThanOrEqual(2)
    expect(el2.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    await unmountNode()

    // (b) Virtualized Entry Point 3 (!wasVirtualized -> virtualized on SAME resetKey)
    const sidVirt = 'sess-v419-ep3-virt'
    clearSessionScrollAnchors()
    const elVirt = await mountNode(
      <StickHost sid={sidVirt} tick={1} isStreaming={false} virtualized={false} scrollHeightPx={3000} />,
    )
    expect(elVirt.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()
    // Record detached anchor externally as happens before virtualized hydration on same resetKey
    recordSessionScrollAnchor(
      sidVirt,
      { scrollTop: 880, isAtBottom: false, topIndex: 10, topSeq: 11, hasNewContent: true },
      { immediate: true },
    )
    await mountNode(
      <StickHost sid={sidVirt} tick={2} isStreaming={false} virtualized scrollHeightPx={4000} />,
    )
    expect(elVirt.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    expect(
      elVirt.querySelector('[data-slot="scroll-to-bottom-pill"]')?.getAttribute('data-has-new-content'),
    ).toBe('true')
    await act(async () => {
      vi.advanceTimersByTime(1600)
    })
    expect(elVirt.querySelector('[data-slot="scroll-to-bottom-pill"]')).not.toBeNull()
    await unmountNode()
    vi.useRealTimers()

    // (c) SplitChatPane standalone ChatMessageList: cold-load does not clobber saved anchor + highlightedSeq jump shows button
    await setupDemoStore('zh-CN')
    const sidSplit = 'sess-v419-split-pane'
    recordSessionScrollAnchor(
      sidSplit,
      { scrollTop: 640, isAtBottom: false, topIndex: null, topSeq: 2, topSeqOffsetPx: -40 },
      { immediate: true },
    )

    // Cold-loading mount (entries=[]) in standalone scroll region (hostProvidesScrollPill === false)
    const commonListProps = {
      sessionId: sidSplit,
      isGroupChat: false,
      bots: [] as Bot[],
      liveTurn: undefined,
      resolveBotAvatar: () => undefined,
      backendDisplayName: (id: string) => id,
      forcedExpandedCalls: {},
      highlightedCallId: null,
      resolvingToolApprovalId: null,
      onReply: () => {},
    }
    await mountNode(
      <div
        data-slot="split-chat-scroll-region"
        style={{ overflowY: 'auto', height: 400 }}
      >
        <ChatMessageList
          {...commonListProps}
          entries={[]}
          highlightedSeq={null}
        />
      </div>,
    )
    await flushMicrotasks()
    const preserved = getSessionScrollAnchor(sidSplit)
    expect(preserved?.isAtBottom).toBe(false)
    expect(preserved?.scrollTop).toBe(640)

    // Hydrate a fresh at-bottom SplitChatPane session, then trigger highlightedSeq jump -> [data-slot="chat-jump-to-bottom"] appears immediately
    await unmountNode()
    clearPersistedSessionScrollAnchors()
    const sidSplitJump = 'sess-v419-split-jump'
    const entries = [
      makeTimelineEntry(sidSplitJump, 1, 'Question one'),
      makeTimelineEntry(sidSplitJump, 2, 'Answer two'),
      makeTimelineEntry(sidSplitJump, 3, 'Question three'),
      makeTimelineEntry(sidSplitJump, 4, 'Answer four'),
    ]
    const splitEl = await mountNode(
      <div data-slot="split-chat-scroll-region" style={{ overflowY: 'auto', height: 400 }}>
        <ChatMessageList
          {...commonListProps}
          sessionId={sidSplitJump}
          entries={entries}
          highlightedSeq={null}
        />
      </div>,
    )
    await flushMicrotasks()
    expect(splitEl.querySelector('[data-slot="chat-jump-to-bottom"]')).toBeNull()

    await mountNode(
      <div data-slot="split-chat-scroll-region" style={{ overflowY: 'auto', height: 400 }}>
        <ChatMessageList
          {...commonListProps}
          sessionId={sidSplitJump}
          entries={entries}
          highlightedSeq={2}
        />
      </div>,
    )
    await flushMicrotasks()
    expect(splitEl.querySelector('[data-slot="chat-jump-to-bottom"]')).not.toBeNull()
  })
})

// ---------------------------------------------------------------------------
// Group 4 — V418 §7B (`INV-V418-SEC7B`)
// ---------------------------------------------------------------------------
describe('V419 Group 4 (V418 §7B): GroupTaskDetailPane Forced Close Audit & Canonical Author Localization', () => {
  it('INV-V418-SEC7B: localizes "Forced close — <reason>" across all 7 locales preserving reason verbatim, and localizes canonical User/System authors', async () => {
    const rawReason = '本次合成课堂练习已确认灯塔问卷处于等待中，仅取消此练习任务。'
    const rawAuditBody = `Forced close — ${rawReason}`

    // 1. Pure helper checks across all 7 locales
    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const formatted = formatTaskCommentBody(rawAuditBody, (k, opts) => i18n.t(k, opts))
      expect(formatted).toContain(rawReason)
      if (locale !== 'en') {
        expect(formatted, `${locale} must not leak raw English Forced close`).not.toContain('Forced close')
      }
      // Ordinary user comment untouched
      expect(formatTaskCommentBody('Normal progress update', (k, opts) => i18n.t(k, opts))).toBe(
        'Normal progress update',
      )
    }

    // 2. Full GroupTaskDetailPane render in zh-CN
    await setupDemoStore('zh-CN')
    const taskId = 'task-v419-sec7b-1'
    const task: GroupTask = {
      task_id: taskId,
      group_session_id: 'group-v419-1',
      title: '灯塔练习任务',
      description: '验证强制关闭审计本地化',
      status: 'cancelled',
      priority: 'normal',
      assignee_bot_id: 'bot-1',
      assignee_display: '潮物理',
      created_by: 'User',
      created_at_ms: 1_770_000_000_000,
      updated_at_ms: 1_770_000_010_000,
      comment_count: 3,
      linked_turn_ids: [],
    } as unknown as GroupTask

    const comments: GroupTaskComment[] = [
      {
        comment_id: 'cmt-1',
        task_id: taskId,
        author_kind: 'user',
        author_id: null,
        author_display: 'User',
        body: rawAuditBody,
        reply_to_comment_id: null,
        created_at_ms: 1_770_000_010_000,
      },
      {
        comment_id: 'cmt-2',
        task_id: taskId,
        author_kind: 'system',
        author_id: null,
        author_display: 'System',
        body: 'Status changed',
        reply_to_comment_id: null,
        created_at_ms: 1_770_000_020_000,
      },
      {
        comment_id: 'cmt-3',
        task_id: taskId,
        author_kind: 'bot',
        author_id: 'bot-1',
        author_display: '潮物理',
        body: '已确认',
        reply_to_comment_id: null,
        created_at_ms: 1_770_000_030_000,
      },
    ] as unknown as GroupTaskComment[]

    const memberBots: Bot[] = []
    vi.spyOn(useAppStore.getState(), 'getGroupTask').mockResolvedValue(null)
    await act(async () => {
      useAppStore.setState((s) => ({
        groupTaskCommentsByTask: {
          ...s.groupTaskCommentsByTask,
          [taskId]: { comments, total: comments.length, hasMore: false, loading: false },
        },
      }))
    })

    const el = await mountNode(
      <GroupTaskDetailPane
        task={task}
        memberBots={memberBots}
        onBack={() => {}}
        onClose={() => {}}
      />,
    )
    await flushMicrotasks()

    const cmt1El = el.querySelector<HTMLElement>('[data-task-comment="cmt-1"]')!
    const cmt2El = el.querySelector<HTMLElement>('[data-task-comment="cmt-2"]')!
    const cmt3El = el.querySelector<HTMLElement>('[data-task-comment="cmt-3"]')!
    expect(cmt1El.textContent).toContain(`强制关闭 — ${rawReason}`)
    expect(cmt1El.textContent).not.toContain('Forced close')
    expect(cmt1El.querySelector('.font-medium')?.textContent).toBe(zhCnLocale.common.you)
    expect(cmt2El.querySelector('.font-medium')?.textContent).toBe(zhCnLocale.group.commentAuthorSystem)
    expect(cmt3El.querySelector('.font-medium')?.textContent).toBe('潮物理')

    // Clicking reply on 'User' comment shows localized author in reply target banner
    const replyBtn = cmt1El.querySelector<HTMLButtonElement>(`button[aria-label="${zhCnLocale.chat.quickReply}"]`)!
    await act(async () => {
      replyBtn.click()
    })
    expect(el.textContent).toContain(
      i18n.t('group.taskReplyingTo', { author: zhCnLocale.common.you }),
    )
    expect(el.textContent).not.toContain('User')
  })
})

// ---------------------------------------------------------------------------
// Group 5 — V418 §7C (`INV-V418-SEC7C`)
// ---------------------------------------------------------------------------
describe('V419 Group 5 (V418 §7C): WorkspaceSetPanel Pending Linked-Repo Draft Guard', () => {
  it('INV-V418-SEC7C: blocks Save with pending draft (alert + inline hint + highlighted Add Repo button), then succeeds after clearing draft or clicking Add Repo', async () => {
    await setupDemoStore('zh-CN')
    await act(async () => {
      useAppStore.setState({
        boundWorkspaces: [
          {
            kind: 'directory',
            scope_id: 'ws-primary-tide-lab',
            dir_hash: 'a'.repeat(64),
            display_name: 'tide-lab',
          },
          {
            kind: 'directory',
            scope_id: 'ws-linked-tide-atlas',
            dir_hash: 'b'.repeat(64),
            display_name: 'tide-atlas',
          },
        ],
        workspaceSets: [],
      })
    })
    const upsertSpy = vi.spyOn(useAppStore.getState(), 'upsertWorkspaceSet').mockResolvedValue({
      set_id: 'set-v419-1',
      display_name: '潮池双仓',
      primary_scope_id: 'ws-primary-tide-lab',
      linked_roots: [],
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    })

    const el = await mountNode(<WorkspaceSetPanel />)
    await flushMicrotasks()

    const nameInput = el.querySelector<HTMLInputElement>('[data-ws-set-name-input]')!
    const aliasInput = el.querySelector<HTMLInputElement>('[data-ws-set-alias-input]')!
    const addLinkedBtn = el.querySelector<HTMLButtonElement>('[data-ws-set-add-linked-btn]')!
    const saveBtn = el.querySelector<HTMLButtonElement>('[data-ws-set-save-btn]')!

    // 1. Fill set name + pending linked alias draft WITHOUT clicking Add Repo
    await act(async () => {
      setNativeInputValue(nameInput, '潮池双仓')
      setNativeInputValue(aliasInput, 'atlas')
    })

    // Hint appears and Add Repo button is highlighted with declared OKLCH tokens
    const hint = el.querySelector<HTMLElement>('[data-ws-set-pending-draft-hint]')
    expect(hint).not.toBeNull()
    expect(hint!.textContent).toBe(zhCnLocale.p2b.workspaceSetPendingLinkedDraft)
    expect(addLinkedBtn.getAttribute('data-ws-set-pending-draft')).toBe('true')
    expect(addLinkedBtn.className).toContain('ring-1')
    expect(addLinkedBtn.className).toContain('ring-ring')
    expect(addLinkedBtn.className).toContain('text-accent-ink')

    // 2. Clicking Save MUST be blocked (0 upsert calls) and surface alert in #workspace-set-error
    await act(async () => {
      saveBtn.click()
    })
    expect(upsertSpy).not.toHaveBeenCalled()
    const alertEl = el.querySelector<HTMLElement>('#workspace-set-error')
    expect(alertEl).not.toBeNull()
    expect(alertEl!.getAttribute('role')).toBe('alert')
    expect(alertEl!.textContent).toBe(zhCnLocale.p2b.workspaceSetPendingLinkedDraft)

    // 3. Clearing the pending draft clears the error & hint, and Save proceeds
    await act(async () => {
      setNativeInputValue(aliasInput, '')
    })
    expect(el.querySelector('[data-ws-set-pending-draft-hint]')).toBeNull()
    expect(el.querySelector('#workspace-set-error')).toBeNull()
    expect(addLinkedBtn.getAttribute('data-ws-set-pending-draft')).toBeNull()

    await act(async () => {
      saveBtn.click()
    })
    await flushMicrotasks()
    expect(upsertSpy).toHaveBeenCalledTimes(1)
    expect(upsertSpy).toHaveBeenCalledWith({
      displayName: '潮池双仓',
      primaryScopeId: 'ws-primary-tide-lab',
      linkedRoots: [],
    })

    // 4. Add Repo path: fill set name + alias + select linked repo -> blocked before Add Repo -> Add Repo clears draft -> Save includes linkedRoot
    upsertSpy.mockClear()
    await act(async () => {
      setNativeInputValue(nameInput, '潮池双仓二号')
      setNativeInputValue(aliasInput, 'atlas')
    })
    const linkedTrigger = el.querySelector<HTMLButtonElement>('[data-ws-set-linked-select]')!
    await act(async () => {
      linkedTrigger.click()
    })
    const atlasOption = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((opt) =>
      opt.textContent?.includes('tide-atlas'),
    )
    expect(atlasOption).toBeDefined()
    await act(async () => {
      atlasOption!.click()
    })
    await act(async () => {
      saveBtn.click()
    })
    expect(upsertSpy).not.toHaveBeenCalled()
    expect(el.querySelector('#workspace-set-error')?.textContent).toBe(
      zhCnLocale.p2b.workspaceSetPendingLinkedDraft,
    )

    await act(async () => {
      addLinkedBtn.click()
    })
    expect(el.querySelector('[data-ws-set-pending-draft-hint]')).toBeNull()
    expect(el.querySelector('#workspace-set-error')).toBeNull()
    expect(el.querySelector('[data-ws-set-draft-root="atlas"]')).not.toBeNull()

    await act(async () => {
      saveBtn.click()
    })
    await flushMicrotasks()
    expect(upsertSpy).toHaveBeenCalledTimes(1)
    expect(upsertSpy).toHaveBeenCalledWith({
      displayName: '潮池双仓二号',
      primaryScopeId: 'ws-primary-tide-lab',
      linkedRoots: [
        {
          alias: 'atlas',
          workspace_scope_id: 'ws-linked-tide-atlas',
          display_name: 'tide-atlas',
          read_only: true,
        },
      ],
    })
  })
})

// ---------------------------------------------------------------------------
// Group 6 — 4.19.0 Governance
// ---------------------------------------------------------------------------
describe('V419 Group 6: 4.19.0 Version Parity, 7-Locale 3,236-Key Symmetry & Protected File Locks', () => {
  it('enforces 4.19.0 version parity, 7x3,236 locale symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts === 4276L', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.19.0')
    expect(APP_VERSION).toBe('4.19.0')
    expect(uiPackageJson.version).toBe('4.19.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3236)

    const newKeys = ['group.taskForcedCloseAudit', 'p2b.workspaceSetPendingLinkedDraft'] as const
    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3236)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)

      for (const k of newKeys) {
        const val = flat[k]
        expect(val, `${locale}.${k}`).toBeTruthy()
        expect(extractPlaceholders(val), `${locale}.${k} placeholders`).toEqual(
          extractPlaceholders(enFlat[k]),
        )
        expect(FORBIDDEN_RE.test(val), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
      }
      if ((LATIN_LOCALES as readonly string[]).includes(locale)) {
        expect(CJK_RE.test(JSON.stringify(data)), `${locale} Latin CJK leak`).toBe(false)
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBe(4276)
  })
})
