// @vitest-environment happy-dom
// V414 UI Cure Regression Suite — Part 1 (Groups 1–5):
// - INV-V413-SEC1-06..07: RichToolReceiptCard safe rejection preview & 7-locale policyDeniedWorkspaceBoundaryAuto
// - INV-V413-SEC2-05..06: Operation-neutral secretRedactionBlocked & IDE save no-modify notice
// - INV-V413-SEC4-01..05 & INV-V413-SEC12D-01..02: Atomic >32 KiB hydration, SHA-256 LRU, block anchor & scroll guard
// - INV-V413-SEC5-03..04: 9 D85 bare English literals scrubbed + unbound process-group cleanup copy
// - INV-V413-SEC7-05..06 & §6/§10: SkillDigestChanged/WorktreeDivergence, BotCapabilitiesTab reconfirm, selectActiveWorktree refreshSkills
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  NeedsYouEntry,
  RecoveryCheckpointSummary,
  RecoveryQueueSnapshot,
  SkillBindingSummary,
  SkillManifestSummary,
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
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { AppShell } from '@/components/shell/AppShell'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'
import {
  formatProtocolErrorMessage,
  isStructuredSystemNoticeError,
  localizeRecoverySummary,
  localizeSystemNoticeMessage,
  localizeToolActionName,
  localizeToolReceiptSummary,
  matchSystemRejectionMessage,
  parseStructuredChatError,
  sanitizeTechnicalDetails,
} from '@/lib/formatProtocolError'
import { sha256Hex } from '@/lib/sha256'
import {
  clearAllVerifiedFullTextCache,
  clearVerifiedFullTextCacheForSession,
  getVerifiedFullTextCacheStats,
  hasShrinkingTruncatedEntry,
  loadFullSessionSnapshot,
} from '@/stores/sessionSnapshotLoader'
import {
  captureLiveSettleBlockAnchor,
  restoreLiveSettleBlockAnchor,
} from '@/lib/liveSettleScrollAnchor'
import {
  clearSessionScrollAnchors,
  recordProgrammaticAnchorScrollTop,
  useStickToBottom,
} from '@/hooks/useStickToBottom'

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

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

beforeEach(async () => {
  clearAllVerifiedFullTextCache()
  clearSessionScrollAnchors()
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  vi.restoreAllMocks()
  clearAllVerifiedFullTextCache()
  clearSessionScrollAnchors()
})

describe('V414 Group 1 (V413 §1): Safe rejection preview & accurate WorkspaceAuto guidance', () => {
  it('INV-V413-SEC1-06: renders non-clickable <code> preview for safe affected_target and renders zero preview/details when empty', async () => {
    const onOpenFile = vi.fn()
    const safeReceipt: ToolReceiptSummary = {
      call_id: 'call-rej-safe',
      tool_name: 'native_permission_denied',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'PolicyDenied: Workspace permission boundary',
      digest: null,
      affected_target: 'python3 -c "print(1)"',
      payload: null,
    }
    const el = await mountNode(
      <RichToolReceiptCard
        receipt={safeReceipt}
        turnId="turn-1"
        sessionId="sess-1"
        effectivePermissionMode="workspace_auto"
        workspaceBound
        forcedExpanded
        onOpenFile={onOpenFile}
      />,
    )
    const preview = el.querySelector<HTMLElement>('[data-tool-rejection-preview]')
    expect(preview).not.toBeNull()
    expect(preview?.tagName).toBe('CODE')
    expect(preview?.textContent).toBe('python3 -c "print(1)"')
    expect(preview?.closest('button')).toBeNull()
    expect(el.querySelector('[data-slot="tool-technical-details"]')).toBeNull()
    expect(onOpenFile).not.toHaveBeenCalled()

    const protectedReceipt: ToolReceiptSummary = {
      ...safeReceipt,
      call_id: 'call-rej-protected',
      summary: 'ProtectedPathDenied: .env',
      affected_target: null,
    }
    const el2 = await mountNode(
      <RichToolReceiptCard
        receipt={protectedReceipt}
        turnId="turn-2"
        sessionId="sess-1"
        effectivePermissionMode="workspace_auto"
        workspaceBound
        forcedExpanded
        onOpenFile={onOpenFile}
      />,
    )
    expect(el2.querySelector('[data-tool-rejection-preview]')).toBeNull()
    expect(el2.querySelector('[data-slot="tool-technical-details"]')).toBeNull()
  })

  it('INV-V413-SEC1-07: removes misleading built-in file tools suggestion across all 7 locales', () => {
    expect(enLocale.errors.policyDeniedWorkspaceBoundaryAuto).not.toMatch(/built-in file tools/i)
    expect(zhCnLocale.errors.policyDeniedWorkspaceBoundaryAuto).not.toContain('内置文件工具')
    expect(zhTwLocale.errors.policyDeniedWorkspaceBoundaryAuto).not.toContain('內建檔案工具')
    expect(jaLocale.errors.policyDeniedWorkspaceBoundaryAuto).not.toContain('組み込みファイルツール')
    for (const [lang, loc] of Object.entries(ALL_LOCALES)) {
      expect(loc.errors.policyDeniedWorkspaceBoundaryAuto.trim().length, lang).toBeGreaterThan(20)
    }
  })
})

describe('V414 Group 2 (V413 §2): Operation-neutral secret redaction & IDE save no-modify copy', () => {
  it('INV-V413-SEC2-05 & SEC2-06: removes hardcoded export-blocked wording and shows file-unmodified notice on IDE save redaction', async () => {
    expect(zhCnLocale.errors.secretRedactionBlocked).not.toContain('已阻止导出')
    expect(enLocale.errors.secretRedactionBlocked).not.toMatch(/export was blocked/i)
    expect(zhTwLocale.errors.secretRedactionBlocked).not.toContain('匯出')
    expect(jaLocale.errors.secretRedactionBlocked).not.toContain('エクスポート')
    expect(esLocale.errors.secretRedactionBlocked).not.toMatch(/exportaci/i)
    expect(frLocale.errors.secretRedactionBlocked).not.toMatch(/export/i)
    expect(ptLocale.errors.secretRedactionBlocked).not.toMatch(/exporta/i)

    const sid = useAppStore.getState().activeSessionId!
    const ws = useAppStore.getState().snapshots[sid]?.summary.workspace
    const scopeId = ws && ws.kind !== 'unbound' ? ws.scope_id : 'scope-demo'

    await act(async () => {
      useAppStore.setState({
        ideContentByPath: { 'pause.txt': '' },
        ideDraftsByPath: { 'pause.txt': 'sk-live-secret-token-12345678901234567890' },
        ideShaByPath: { 'pause.txt': 'a'.repeat(64) },
        ideTruncatedByPath: { 'pause.txt': false },
      })
    })

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'write_workspace_file') {
        throw new ProtocolErrorException({
          code: 'secret_redaction_blocked',
          message: 'SecretRedactionBlocked',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })

    let result: 'saved' | 'conflict' | 'failed' = 'saved'
    await act(async () => {
      result = await useAppStore.getState().saveWorkspaceFile(sid, scopeId, 'pause.txt')
    })
    expect(result).toBe('failed')
    expect(useAppStore.getState().ideFileErrorByPath['pause.txt']).toBe(
      zhCnLocale.ide.saveSecretRedactionBlocked,
    )
    expect(zhCnLocale.ide.saveSecretRedactionBlocked).toContain('未被修改')
    expect(enLocale.ide.saveSecretRedactionBlocked).toMatch(/not modified/i)
  })
})

describe('V414 Group 3 (V413 §4 & §12D): Atomic >32 KiB hydration, SHA-256 LRU, live settle anchor & scroll guards', () => {
  it('INV-V413-SEC4-01, SEC4-03, SEC4-05: defers Phase-1 shrink during live handoff, backfills SHA-256 LRU without mutating raw snapshot, and handles Phase-2 failure cleanly', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const fullText = Array.from({ length: 20 }, (_, i) => `## 第${i + 1}节\n${'声学共振内容'.repeat(90)}`).join('\n\n')
    const fullBytes = new TextEncoder().encode(fullText)
    const fullSha = sha256Hex(fullBytes)
    const prefix = fullText.slice(0, 400)
    const prefixBytes = new TextEncoder().encode(prefix).length
    const tail = fullText.slice(prefix.length)
    const tailMid = Math.floor(tail.length / 2)
    const tailPart1 = tail.slice(0, tailMid)
    const tailPart2 = tail.slice(tailMid)
    const tailPart1Bytes = new TextEncoder().encode(tailPart1).length

    const baseSnap: CanonicalSessionSnapshot = {
      ...useAppStore.getState().snapshots[sid]!,
      head_seq: 2,
      entries: [
        {
          session_id: sid,
          seq: 1,
          timestamp_ms: 1000,
          kind: { kind: 'user_message', text: 'Write 20 sections', attachments: [], mentions: [] },
        },
        {
          session_id: sid,
          seq: 2,
          timestamp_ms: 2000,
          kind: {
            kind: 'assistant_message',
            turn_id: 'turn-long-20',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'codex',
            model_id: 'gpt-5',
            text: prefix,
            full_text_bytes: fullBytes.length,
            full_text_sha256: fullSha,
            tool_receipts: [],
          },
        },
      ],
    }

    expect(
      hasShrinkingTruncatedEntry(baseSnap, null, { turn_id: 'turn-long-20', text: fullText }),
    ).toBe(true)

    let resolveChunk!: (val: unknown) => void
    const chunkDeferred = new Promise((r) => {
      resolveChunk = r
    })
    let chunkCalls = 0
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return {
          op: 'session_loaded',
          snapshot: {
            ...baseSnap,
            entries: baseSnap.entries.map((e) => ({ ...e, kind: { ...e.kind } })),
          },
        }
      }
      if (req.op === 'read_timeline_entry_text_chunk' && req.session_id === sid) {
        chunkCalls += 1
        if (chunkCalls === 1) {
          await chunkDeferred
        }
        if (req.offset === prefixBytes) {
          return {
            op: 'timeline_entry_text_chunk',
            session_id: sid,
            seq: 2,
            offset: prefixBytes,
            next_offset: prefixBytes + tailPart1Bytes,
            total_bytes: fullBytes.length,
            content_sha256: fullSha,
            text_chunk: tailPart1,
            done: false,
          }
        }
        return {
          op: 'timeline_entry_text_chunk',
          session_id: sid,
          seq: 2,
          offset: prefixBytes + tailPart1Bytes,
          next_offset: null,
          total_bytes: fullBytes.length,
          content_sha256: fullSha,
          text_chunk: tailPart2,
          done: true,
        }
      }
      return origQuery(req)
    })

    // Seed active liveTurn with full 20 sections before refreshSessionSnapshot runs
    await act(async () => {
      useAppStore.setState((s) => ({
        liveTurns: {
          ...s.liveTurns,
          [sid]: {
            session_id: sid,
            turn_id: 'turn-long-20',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'codex',
            model_id: 'gpt-5',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: fullText,
            last_seq: 2,
            status: 'completed',
            error: null,
          },
        },
      }))
    })

    let refreshPromise!: Promise<CanonicalSessionSnapshot | null>
    await act(async () => {
      refreshPromise = useAppStore.getState().refreshSessionSnapshot(sid)
      await Promise.resolve()
      await Promise.resolve()
    })
    // While Phase-2 is pending, Phase-1 truncated prefix must NOT have overwritten snapshots[sid]
    const midEntry = useAppStore.getState().snapshots[sid]?.entries.find((e) => e.seq === 2)
    expect(midEntry).toBeUndefined()

    await act(async () => {
      resolveChunk(undefined)
      await refreshPromise
    })
    const finalEntry = useAppStore.getState().snapshots[sid]?.entries.find((e) => e.seq === 2)
    expect(finalEntry?.kind.kind === 'assistant_message' ? finalEntry.kind.text : '').toBe(fullText)
    expect(getVerifiedFullTextCacheStats().entries).toBe(1)

    // Re-entering session backfills onBaseSnapshot from SHA-256 LRU while still running chunk RPC on unmutated snapshot
    let baseSnapshotText = ''
    const beforeCalls = chunkCalls
    await loadFullSessionSnapshot(demo, sid, {
      onBaseSnapshot: (snap) => {
        const e2 = snap.entries.find((e) => e.seq === 2)
        if (e2?.kind.kind === 'assistant_message') baseSnapshotText = e2.kind.text
      },
    })
    expect(baseSnapshotText).toBe(fullText)
    expect(chunkCalls).toBe(beforeCalls + 2)

    clearVerifiedFullTextCacheForSession(sid)
    expect(getVerifiedFullTextCacheStats().entries).toBe(0)

    // Phase-2 failure cleanly commits Phase-1 prefix + hydration error without throwing
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return { op: 'session_loaded', snapshot: baseSnap }
      }
      if (req.op === 'read_timeline_entry_text_chunk') {
        throw new Error('chunk timeout')
      }
      return origQuery(req)
    })
    await act(async () => {
      await useAppStore.getState().refreshSessionSnapshot(sid)
    })
    expect(useAppStore.getState().hydrationErrorsBySession[sid]?.[2]?.code).toBe('chunk_fetch_failed')
    const fallbackEntry = useAppStore.getState().snapshots[sid]?.entries.find((e) => e.seq === 2)
    expect(fallbackEntry?.kind.kind === 'assistant_message' ? fallbackEntry.kind.text : '').toBe(prefix)
  })

  it('INV-V413-SEC4-02: liveSettleScrollAnchor captures O(log B) visible block and restores within ±2px across height delta', () => {
    const scroller = document.createElement('div')
    Object.defineProperty(scroller, 'clientHeight', { value: 600, configurable: true })
    Object.defineProperty(scroller, 'scrollHeight', { value: 4000, configurable: true })
    scroller.scrollTop = 1200
    scroller.getBoundingClientRect = () =>
      ({ top: 100, bottom: 700, height: 600, left: 0, right: 800, width: 800, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect

    const liveArticle = document.createElement('article')
    liveArticle.setAttribute('data-slot', 'live-turn')
    liveArticle.setAttribute('data-turn-id', 'turn-20')
    liveArticle.getBoundingClientRect = () =>
      ({ top: -1100, bottom: 2900, height: 4000, left: 0, right: 800, width: 800, x: 0, y: -1100, toJSON: () => ({}) }) as DOMRect
    const liveBody = document.createElement('div')
    liveBody.className = 'msg-body'
    for (let i = 0; i < 20; i += 1) {
      const h2 = document.createElement('h2')
      h2.textContent = `第${i + 1}节 声学专题`
      const top = -1100 + i * 110
      h2.getBoundingClientRect = () =>
        ({ top, bottom: top + 100, height: 100, left: 0, right: 800, width: 800, x: 0, y: top, toJSON: () => ({}) }) as DOMRect
      liveBody.appendChild(h2)
    }
    liveArticle.appendChild(liveBody)
    scroller.appendChild(liveArticle)

    const anchor = captureLiveSettleBlockAnchor(scroller, 'turn-20')
    expect(anchor).not.toBeNull()
    expect(anchor?.textPrefix).toContain('第12节')
    expect(anchor?.offsetTopPx).toBe(10)

    // Replace live bubble with persisted article shifted up by -180px (ThinkingBlock collapsed)
    scroller.innerHTML = ''
    const persisted = document.createElement('article')
    persisted.setAttribute('data-entry-kind', 'assistant_message')
    persisted.setAttribute('data-turn-id', 'turn-20')
    const pBody = document.createElement('div')
    pBody.className = 'msg-body'
    for (let i = 0; i < 20; i += 1) {
      const h2 = document.createElement('h2')
      h2.textContent = `第${i + 1}节 声学专题`
      const top = -1280 + i * 110
      h2.getBoundingClientRect = () =>
        ({ top, bottom: top + 100, height: 100, left: 0, right: 800, width: 800, x: 0, y: top, toJSON: () => ({}) }) as DOMRect
      pBody.appendChild(h2)
    }
    persisted.appendChild(pBody)
    scroller.appendChild(persisted)

    const nextTop = restoreLiveSettleBlockAnchor(scroller, anchor)
    expect(nextTop).toBe(1020)
    expect(scroller.scrollTop).toBe(1020)
  })

  it('INV-V413-SEC12D-01 & SEC12D-02: wheel-up detach survives queued distance=0 scroll, PageUp/upward scroll detaches, and programmatic anchor preserves userScrolledUp', async () => {
    let tick = 0
    function Harness({ dep }: { dep: number }) {
      const { scrollRef, isAtBottom, onScroll, onWheel, scrollToBottom } = useStickToBottom(
        [dep],
        48,
        'sess-scroll-guard',
      )
      return (
        <div>
          <div
            ref={scrollRef}
            data-testid="scroller"
            data-at-bottom={isAtBottom ? 'true' : 'false'}
            onScroll={onScroll}
            onWheel={onWheel}
          >
            <div />
          </div>
          <button type="button" data-testid="to-bottom" onClick={scrollToBottom}>
            bottom
          </button>
        </div>
      )
    }

    const el = await mountNode(<Harness dep={tick} />)
    const scroller = el.querySelector<HTMLDivElement>('[data-testid="scroller"]')!
    const toBottomBtn = el.querySelector<HTMLButtonElement>('[data-testid="to-bottom"]')!
    const isAtBottomNow = () => scroller.getAttribute('data-at-bottom') === 'true'
    let mockScrollHeight = 2000
    Object.defineProperty(scroller, 'clientHeight', { value: 500, configurable: true })
    Object.defineProperty(scroller, 'scrollHeight', { get: () => mockScrollHeight, configurable: true })
    scroller.scrollTop = 1500

    // Streaming delta triggers programmatic follow
    tick += 1
    mockScrollHeight = 2100
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Harness dep={tick} />
        </TooltipProvider>,
      )
    })
    expect(isAtBottomNow()).toBe(true)

    // User scrolls up via wheel -> immediately detached
    scroller.scrollTop = 1600
    await act(async () => {
      scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }))
    })
    expect(isAtBottomNow()).toBe(false)

    // Queued async scroll event from previous follow arrives with distance === 0 and scrollTop === prevScrollTop
    await act(async () => {
      scroller.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(isAtBottomNow()).toBe(false)

    // Further streaming delta must NOT snap back to bottom
    const savedTop = scroller.scrollTop
    tick += 1
    mockScrollHeight = 2300
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Harness dep={tick} />
        </TooltipProvider>,
      )
    })
    expect(scroller.scrollTop).toBe(savedTop)
    expect(isAtBottomNow()).toBe(false)

    // Programmatic anchor compensation preserves detached state on scroll
    recordProgrammaticAnchorScrollTop(scroller, 1580)
    scroller.scrollTop = 1580
    await act(async () => {
      scroller.dispatchEvent(new Event('scroll', { bubbles: true }))
    })
    expect(isAtBottomNow()).toBe(false)

    // Re-pin to bottom, then verify PageUp immediately detaches
    await act(async () => {
      toBottomBtn.click()
    })
    expect(isAtBottomNow()).toBe(true)
    await act(async () => {
      scroller.dispatchEvent(new KeyboardEvent('keydown', { key: 'PageUp', bubbles: true }))
    })
    expect(isAtBottomNow()).toBe(false)
  })
})

describe('V414 Group 4 (V413 §5): 9 D85 bare English literals scrubbed & honest unbound process cleanup copy', () => {
  it('INV-V413-SEC5-03: localizes all 9 D85 literals across all 6 non-English locales with 0 bare English leakage', async () => {
    const nonEnLocales = ['zh-CN', 'zh-TW', 'ja', 'es', 'fr', 'pt'] as const
    for (const lang of nonEnLocales) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      // S1 & S2 & S6
      for (const s of [
        'Read-only reconciliation required',
        'Unverified effect — read-only reconciliation required',
        'Unverified native turn completion — read-only reconciliation required',
        'Unverified native write/command outcome — read-only reconciliation required',
        'Native process group cleanup unconfirmed — read-only reconciliation required',
      ]) {
        const parsed = parseStructuredChatError({
          code: 'unknown_side_effect_in_flight',
          message: s,
          details: s,
          workspaceBound: true,
        })
        expect(parsed.title, `${lang} title for ${s}`).not.toContain('reconciliation required')
        expect(parsed.rawDetails ?? '', `${lang} details for ${s}`).not.toContain('reconciliation required')
        expect(sanitizeTechnicalDetails(s, s)).toBeNull()
        expect(localizeToolReceiptSummary(s)).not.toContain('reconciliation required')
      }
      // S3
      expect(localizeRecoverySummary('Live external write requires reconciliation')).not.toContain(
        'Live external write',
      )
      // S4 & S5
      for (const tool of ['native', 'file_edit', 'bash', 'mcp']) {
        expect(localizeToolActionName(tool), `${lang} tool ${tool}`).not.toBe(tool)
      }
      // S7
      const s7 = 'Cannot verify Codex workspace approvals. Use read-only mode or a supported engine.'
      expect(formatProtocolErrorMessage({
        code: 'unsupported',
        message: s7,
        retryable: false,
        recovery_action: { kind: 'none' },
      })).not.toContain('Cannot verify Codex')
      // S8
      expect(localizeToolReceiptSummary('Workspace changes: red.txt, blue.txt')).not.toContain(
        'Workspace changes:',
      )
      // S9
      const s9 = 'Assignment changed. Review the group tasks before continuing.'
      expect(localizeSystemNoticeMessage(s9)).not.toContain('Assignment changed')
    }
  })

  it('INV-V413-SEC5-04: renders honest no-workspace process cleanup copy across RichToolReceiptCard, AppShell, and NeedsYouView when unbound', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })

    // 1. RichToolReceiptCard unbound
    const receipt: ToolReceiptSummary = {
      call_id: 'call-unbound-1',
      tool_name: 'native',
      tier: 'write_or_command_card',
      status: 'outcome_unknown',
      summary: 'Native process group cleanup unconfirmed — read-only reconciliation required',
      digest: null,
      affected_target: null,
      payload: null,
    }
    const cardEl = await mountNode(
      <RichToolReceiptCard
        receipt={receipt}
        turnId="turn-u1"
        sessionId="sess-unbound"
        workspaceBound={false}
        forcedExpanded
      />,
    )
    expect(cardEl.textContent).not.toContain('工作区')
    expect(cardEl.textContent).not.toContain('外部写入')
    expect(cardEl.textContent).not.toContain('native')
    expect(cardEl.textContent).toContain('进程组清理未确认')

    // 2. AppShell banner + NeedsYouView for unbound session
    const unboundSid = 'sess-pure-chat-unbound'
    const cp: RecoveryCheckpointSummary = {
      command_id: 'cmd-unbound-1',
      action_id: 'act-unbound-1',
      session_id: unboundSid,
      turn_id: 'turn-u1',
      attempt_count: 1,
      max_recovery_attempts: 3,
      status: 'review',
      disposition: { kind: 'outcome_unknown_review', reasons: ['unknown_external_write'] },
      has_unknown_external_write: true,
      has_pending_human_approval: false,
      idempotent_safe: false,
      summary: 'Live external write requires reconciliation',
    }
    const nyEntry: NeedsYouEntry = {
      item_id: 'ny-unbound-1',
      rev: 1,
      severity: 'high',
      title: 'Recovery review',
      summary: cp.summary,
      workspace_scope_id: null,
      bot_id: null,
      requires_host_approval_receipt: true,
      created_at_ms: 1765700000000,
      detail: { kind: 'recovery_checkpoint', entry: cp },
    }
    const queue: RecoveryQueueSnapshot = {
      auto_resume_safe_count: 0,
      human_review_required_count: 1,
      halted_count: 0,
      entries: [cp],
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeView: 'chat',
        sessions: [
          ...s.sessions,
          {
            ...s.sessions[0],
            session_id: unboundSid,
            workspace: { kind: 'unbound' },
          },
        ],
        recoveryQueue: queue,
        needsYouEntries: [nyEntry],
      }))
    })

    const shellEl = await mountNode(
      <AppShell macOverride={false}>
        <div>chat</div>
      </AppShell>,
    )
    const banner = shellEl.querySelector<HTMLElement>('[data-slot="recovery-banner"]')!
    expect(banner.textContent).not.toContain('工作区')
    expect(banner.textContent).not.toContain('外部写入')
    expect(banner.textContent).toContain('进程')

    vi.spyOn(useAppStore.getState(), 'refreshNeedsYou').mockResolvedValue(undefined)
    const nyEl = await mountNode(<NeedsYouView />)
    const nyCard = nyEl.querySelector<HTMLElement>('[data-needs-you-card="ny-unbound-1"]')!
    expect(nyCard.textContent).not.toContain('工作区')
    expect(nyCard.textContent).not.toContain('外部写入')
    expect(nyCard.textContent).toContain('进程')
  })
})

describe('V414 Group 5 (V413 §6, §7, §10): Skill diagnostics, reconfirm badge & worktree skill refresh', () => {
  it('INV-V413-SEC7-05 & §6: renders localized SkillDigestChanged/SkillWorktreeDivergence and local-managed createFormatHint', async () => {
    for (const [lang, loc] of Object.entries(ALL_LOCALES)) {
      await act(async () => {
        await i18n.changeLanguage(lang)
      })
      expect(loc.skills.createFormatHint).toContain('Hexagon')

      expect(isStructuredSystemNoticeError(null, 'SkillDigestChanged:moon')).toBe(true)
      expect(isStructuredSystemNoticeError(null, 'SkillWorktreeDivergence:moon')).toBe(true)

      const digestMatch = matchSystemRejectionMessage('SkillDigestChanged:moon')
      expect(digestMatch?.title, `${lang} digest title`).toContain('moon')
      expect(digestMatch?.title, `${lang} digest title`).not.toContain('SkillDigestChanged')
      expect(digestMatch?.reason.length, `${lang} digest hint`).toBeGreaterThan(10)

      const divMatch = matchSystemRejectionMessage('SkillWorktreeDivergence:moon')
      expect(divMatch?.title, `${lang} div title`).toContain('moon')
      expect(divMatch?.title, `${lang} div title`).not.toContain('SkillWorktreeDivergence')
    }
  })

  it('INV-V413-SEC7-06: BotCapabilitiesTab shows reconfirm badge on digest drift and rebinds with new digest on click', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const bot = useAppStore.getState().bots[0]!
    const bindSpy = vi.spyOn(useAppStore.getState(), 'bindBotSkill').mockResolvedValue(true)
    vi.spyOn(useAppStore.getState(), 'refreshSkills').mockResolvedValue(undefined)

    const manifest: SkillManifestSummary = {
      name: 'moon',
      trigger_description: 'Moon skill',
      scope: { kind: 'workspace', workspace_scope_id: 'scope-studio' },
      content_digest: 'b'.repeat(64),
      revision: 1,
      slash_command: null,
      lifecycle_hook: null,
    }
    const driftedBinding: SkillBindingSummary = {
      target: { kind: 'bot', bot_id: bot.bot_id },
      skill_name: 'moon',
      content_digest: 'a'.repeat(64),
      enabled: false,
    }

    await act(async () => {
      useAppStore.setState({
        skillManifests: [manifest],
        skillBindings: [driftedBinding],
        skillBindingsByBot: { [bot.bot_id]: [driftedBinding] },
      })
    })

    const el = await mountNode(
      <BotCapabilitiesTab
        bot={bot}
        activeWorkspaceScope={{
          kind: 'git_repo',
          scope_id: 'scope-studio',
          common_dir_hash: 'd'.repeat(64),
          display_name: 'studio413',
          branch: 'main',
          dirty_count: 0,
        }}
      />,
    )
    const btn = el.querySelector<HTMLButtonElement>('[data-skill-reconfirm="moon"]')
    expect(btn).not.toBeNull()
    expect(btn?.textContent).toContain(zhCnLocale.skills.reconfirmChangedBadge)

    await act(async () => {
      btn!.click()
    })
    expect(bindSpy).toHaveBeenCalledWith(bot.bot_id, 'moon', 'b'.repeat(64), 'scope-studio')
  })

  it('§10 optional polish: selectActiveWorktree triggers refreshSkills(null, null)', async () => {
    const refreshSkillsSpy = vi.spyOn(useAppStore.getState(), 'refreshSkills').mockResolvedValue(undefined)
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'select_active_worktree') {
        return {
          op: 'active_worktree_selected',
          workspace_scope_id: req.workspace_scope_id,
          worktree: {
            worktree_id: req.worktree_id,
            workspace_scope_id: req.workspace_scope_id,
            kind: 'managed_worktree',
            branch_name: 'resonance413',
            head_oid: '1234abcd',
            display_label: 'linked413',
            is_main: false,
            is_current: true,
            is_bound: true,
            lifecycle: { kind: 'active' },
            active_turn_count: 0,
            destructive_git_blocked: false,
            active_leases: [],
          },
        }
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().selectActiveWorktree('scope-studio', 'wt-linked')
    })
    expect(refreshSkillsSpy).toHaveBeenCalledWith(null, null)
  })
})
