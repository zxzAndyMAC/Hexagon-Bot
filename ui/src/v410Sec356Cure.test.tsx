// V410 §3 + §5 + §6 Regression Suite:
// - §3: Pure-UI BrowserCuaSidecar bleed-stop (select-none touch-none, dragstart & primary
//   pointerdown preventDefault, >=4px drag suppresses trailing Click, <4px / post-outside-drag /
//   synthetic click still dispatch Click, annotateMode 100% untouched).
// - §5 (INV-V410-SEC5-04..09):
//   - 04: Single-source-of-truth isInlineSessionErrorVisibleInChat breaks double-suppression
//     deadlock (inlineError_visible XOR systemNotice_visible === true).
//   - 05: Clearing sessionErrors on next message never pops in a hidden red card; no-assistant
//     tail preserves d72UiFixes inlineError-visible / duplicate-notice-suppressed invariant.
//   - 06: WORKSPACE_MODIFIED_FAILURE_RE strips diagnostic tokens before extracting paths and
//     renders localized 7-locale rawDetails with verbatim diagnostic tokens on the next line.
//   - 07: Restrained 7-locale assistant-tools-only-note renders ONLY for committed, non-folded,
//     non-failed, empty-text, no-thinking, all-committed receipt rows.
//   - 08/09: 7-locale exact key & {{placeholder}} parity (3,114 keys each), 0 FORBIDDEN_RE /
//     jargon hits, 0 Latin-locale CJK leaks.
// - §6 (INV-V410-SEC6-03..07):
//   - 03: Exact { anchor: colPos, head: colPos } column positioning preserved (not lineObj.to).
//   - 04: [data-slot="ide-cm6-host"] flex-col min-h-0 overflow-hidden & cm6Theme flex:1 1 0%/minHeight:0.
//   - 05: openFileAtLocation skips redundant openWorkspaceFile IPC on already-loaded active file;
//     RepoMapDrawer routes through openFileAtLocation; Cm6CodeSurface calls requestMeasure + focus +
//     post-focus rAF visibility verification + 250ms ResizeObserver single recenter.
//   - 06: Line jump triggers 0 gutterCompRef / lintCompRef compartment rebuilds.
//   - 07: IdeStatusBar @container overflow-hidden, @[520px]/@[420px] container breakpoints,
//     left-group min-w-0 overflow-hidden, BranchWorktreePopover trigger min-w-0, shrink-0 counts/cursor.
import { act, createRef, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { Compartment } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  ErrorCode,
  QueryRequest,
  QueryResponse,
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
import {
  formatProtocolErrorMessage,
  isInlineSessionErrorVisibleInChat,
  parseStructuredChatError,
  shouldSuppressSystemNoticeEntry,
} from '@/lib/formatProtocolError'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { ChatView } from '@/components/views/ChatView'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { ChatMessageItem, LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { Cm6CodeSurface, type Cm6SurfaceHandle } from '@/components/views/ide/Cm6CodeSurface'
import { IdeStatusBar } from '@/components/views/ide/IdeStatusBar'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

type LocaleCode = 'en' | 'es' | 'fr' | 'ja' | 'pt' | 'zh-CN' | 'zh-TW'

const ALL_LOCALES: Record<LocaleCode, typeof enLocale> = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
}

const LATIN_LOCALES: LocaleCode[] = ['en', 'es', 'fr', 'pt']

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const JARGON_RE =
  /\b(?:L0|MCP|PrivacyShield|ReadOnlyPlan|Codex|HOME|cwd|0700|IPC|stderr|daemon|worktree|allowlisted)\b|白名单|白名單/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let container: HTMLDivElement | null = null
let root: Root | null = null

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

async function flushMicrotasks(rounds = 6): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

async function setupDemoStore(lang: LocaleCode = 'zh-CN'): Promise<{
  demo: DemoTransport
  sessionId: string
  scopeId: string
}> {
  await i18n.changeLanguage(lang)
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  const st = useAppStore.getState()
  const gitSess = st.sessions.find((s) => !s.archived && s.workspace.kind === 'git_repo')!
  await act(async () => {
    await useAppStore.getState().selectSession(gitSess.session_id)
  })
  const scopeId = gitSess.workspace.kind === 'git_repo' ? gitSess.workspace.scope_id : ''
  return { demo, sessionId: gitSess.session_id, scopeId }
}

function makePointerEvent(
  type: string,
  opts: { pointerId?: number; button?: number; clientX?: number; clientY?: number },
): Event {
  const Ctor = typeof PointerEvent !== 'undefined' ? PointerEvent : MouseEvent
  return new Ctor(type, {
    bubbles: true,
    cancelable: true,
    button: opts.button ?? 0,
    clientX: opts.clientX ?? 0,
    clientY: opts.clientY ?? 0,
    ...(typeof PointerEvent !== 'undefined' ? { pointerId: opts.pointerId ?? 1 } : {}),
  })
}

function makeUserEntry(sessionId: string, seq: number, text: string): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1_760_000_000_000 + seq * 1000,
    kind: {
      kind: 'user_message',
      text,
      attachments: [],
      mentions: [],
      reply_to: null,
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  opts: {
    text?: string
    reasoning_summary?: Extract<TimelineEntry['kind'], { kind: 'assistant_message' }>['reasoning_summary']
    tool_receipts?: ToolReceiptSummary[]
    bot_id?: string
  } = {},
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1_760_000_000_000 + seq * 1000,
    kind: {
      kind: 'assistant_message',
      bot_id: opts.bot_id ?? 'bot-architect',
      turn_id: turnId,
      attempt_epoch: 1,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      text: opts.text ?? '',
      reasoning_summary: opts.reasoning_summary ?? null,
      tool_receipts: opts.tool_receipts ?? [],
    },
  }
}

function makeSystemNotice(
  sessionId: string,
  seq: number,
  code: ErrorCode | null,
  message: string,
  severity: 'info' | 'warning' | 'alert' = 'alert',
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1_760_000_000_000 + seq * 1000,
    kind: {
      kind: 'system_notice',
      severity,
      code,
      message,
    },
  }
}

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (typeof obj !== 'object' || obj === null) return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'object' && v !== null && !Array.isArray(v)) {
      Object.assign(out, flattenKeys(v, key))
    } else {
      out[key] = String(v)
    }
  }
  return out
}

function extractPlaceholders(s: string): string[] {
  return [...s.matchAll(/\{\{([^}]+)\}\}/g)].map((m) => m[1].trim()).sort()
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('V410 §3: BrowserCuaSidecar pure-UI bleed-stop', () => {
  it('applies select-none touch-none, prevents dragstart & primary pointerdown, suppresses >=4px trailing click, preserves <4px / post-outside-drag / synthetic click, and keeps annotateMode untouched', async () => {
    const { demo } = await setupDemoStore('zh-CN')
    const cmdSpy = vi.spyOn(demo, 'command')

    const el = await mountNode(<BrowserCuaSidecar isVisible />)
    await flushMicrotasks(10)

    const stage = el.querySelector<HTMLDivElement>('[data-slot="browser-frame-stage"]')!
    const overlay = el.querySelector<SVGSVGElement>('[data-slot="browser-overlay"]')!
    expect(stage).not.toBeNull()
    expect(overlay).not.toBeNull()

    // 1. select-none touch-none on both stage & overlay
    expect(stage.className).toContain('select-none')
    expect(stage.className).toContain('touch-none')
    expect(overlay.getAttribute('class')).toContain('select-none')
    expect(overlay.getAttribute('class')).toContain('touch-none')

    // Give overlay a deterministic bounding box matching the default viewport
    vi.spyOn(overlay, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1280,
      bottom: 720,
      width: 1280,
      height: 720,
      toJSON: () => ({}),
    })

    // 2. dragstart is prevented on both stage & overlay
    const stageDrag = new Event('dragstart', { bubbles: true, cancelable: true })
    await act(async () => {
      stage.dispatchEvent(stageDrag)
    })
    expect(stageDrag.defaultPrevented).toBe(true)

    const overlayDrag = new Event('dragstart', { bubbles: true, cancelable: true })
    await act(async () => {
      overlay.dispatchEvent(overlayDrag)
    })
    expect(overlayDrag.defaultPrevented).toBe(true)

    // 3. Primary pointerdown in live mode calls preventDefault; non-primary does not
    const nonPrimaryDown = makePointerEvent('pointerdown', { pointerId: 1, button: 2, clientX: 100, clientY: 100 })
    await act(async () => {
      overlay.dispatchEvent(nonPrimaryDown)
    })
    expect(nonPrimaryDown.defaultPrevented).toBe(false)

    cmdSpy.mockClear()

    // 4. Drag >= 4px suppresses trailing click (0 Click RPCs)
    const dragDown = makePointerEvent('pointerdown', { pointerId: 7, button: 0, clientX: 100, clientY: 100 })
    await act(async () => {
      overlay.dispatchEvent(dragDown)
    })
    expect(dragDown.defaultPrevented).toBe(true)

    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 7, button: 0, clientX: 105, clientY: 100 }))
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 7, button: 0, clientX: 105, clientY: 100 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 105, clientY: 100 }))
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'click'),
    ).toHaveLength(0)

    // 5. Drag >= 4px released OUTSIDE overlay (no pointerup/click on overlay) MUST NOT poison next click
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 8, button: 0, clientX: 120, clientY: 120 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 8, button: 0, clientX: 160, clientY: 150 }))
    })
    // Now user performs a normal < 4px click (pointerdown resets suppressNextOverlayClickRef!)
    await act(async () => {
      overlay.dispatchEvent(makePointerEvent('pointerdown', { pointerId: 9, button: 0, clientX: 200, clientY: 200 }))
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 9, button: 0, clientX: 202, clientY: 201 }))
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 9, button: 0, clientX: 202, clientY: 201 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 202, clientY: 201 }))
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'click'),
    ).toHaveLength(1)

    // 6. Direct synthetic click event (no pointerdown) still dispatches Click normally
    cmdSpy.mockClear()
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 300, clientY: 240 }))
    })
    await flushMicrotasks()
    expect(
      cmdSpy.mock.calls.filter(([c]) => c.op === 'dispatch_browser_input' && c.action.kind === 'click'),
    ).toHaveLength(1)

    // 7. annotateMode is 100% untouched (no preventDefault on pointerdown, clicks still annotate)
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().setBrowserAnnotateMode(true)
    })
    await flushMicrotasks()
    const annotateDown = makePointerEvent('pointerdown', { pointerId: 10, button: 0, clientX: 180, clientY: 180 })
    await act(async () => {
      overlay.dispatchEvent(annotateDown)
      overlay.dispatchEvent(makePointerEvent('pointermove', { pointerId: 10, button: 0, clientX: 220, clientY: 220 }))
      overlay.dispatchEvent(makePointerEvent('pointerup', { pointerId: 10, button: 0, clientX: 220, clientY: 220 }))
      overlay.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 220, clientY: 220 }))
    })
    await flushMicrotasks()
    expect(annotateDown.defaultPrevented).toBe(false)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'annotate_browser_element')).toBe(true)
  })
})

describe('V410 §5 (INV-V410-SEC5-04..09): Deadlock break, 7-locale details, tools-only note & i18n parity', () => {
  it('INV-V410-SEC5-04 & 05: enforces inlineError_visible XOR systemNotice_visible === true across recovery row, clearing sessionErrors, and no-assistant tail', async () => {
    const { sessionId } = await setupDemoStore('zh-CN')
    const baseSnap = useAppStore.getState().snapshots[sessionId]!
    const turnId = 'turn-v410-sec5-recover'
    const committedWrite: ToolReceiptSummary = {
      call_id: 'call-write-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Native workspace edit',
      affected_target: '春天/朝.txt',
    }
    const failMessage =
      'Turn failed after modifying workspace files (2): 春天/暮.txt, 春天/朝.txt [cause=acp_stop:cancelled]'

    const recoveryEntries: TimelineEntry[] = [
      makeUserEntry(sessionId, 1, '写入 春天/朝.txt 和 春天/暮.txt'),
      makeAssistantEntry(sessionId, 2, turnId, { text: '', tool_receipts: [committedWrite] }),
      makeSystemNotice(sessionId, 3, 'policy_hard_refusal', failMessage),
    ]
    const activeErr = {
      session_id: sessionId,
      turn_id: turnId,
      error: {
        code: 'policy_hard_refusal' as const,
        message: failMessage,
        details: failMessage,
        retryable: false,
        recovery_action: { kind: 'none' as const },
      },
    }

    // Pure predicate XOR checks for recovery row scenario
    expect(
      isInlineSessionErrorVisibleInChat({
        activeSessionError: activeErr,
        entries: recoveryEntries,
      }),
    ).toBe(false)
    expect(
      shouldSuppressSystemNoticeEntry({
        entry: recoveryEntries[2],
        snapshotEntries: recoveryEntries,
        activeSessionError: activeErr,
      }),
    ).toBe(false)

    const snapWithRecovery: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 3,
      entries: recoveryEntries,
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sessionId]: snapWithRecovery },
        sessionErrors: { ...s.sessionErrors, [sessionId]: activeErr },
      }))
    })

    const el = await mountNode(<ChatView />)
    await flushMicrotasks()

    // INV-V410-SEC5-04: Exactly 1 red card visible immediately (persisted SystemNotice), 0 inlineError, 0 deadlock
    const inlineCardBefore = el.querySelector('[data-slot="session-inline-error"]')
    const noticeCardBefore = el.querySelector('[data-entry-seq="3"] [data-slot="structured-error-card"]')
    expect(inlineCardBefore).toBeNull()
    expect(noticeCardBefore).not.toBeNull()
    expect(Boolean(inlineCardBefore) !== Boolean(noticeCardBefore)).toBe(true)

    // INV-V410-SEC5-05: Clearing sessionErrors (simulating next message send) does NOT pop in a newly hidden card
    await act(async () => {
      useAppStore.setState((s) => ({
        sessionErrors: { ...s.sessionErrors, [sessionId]: null },
      }))
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-slot="session-inline-error"]')).toBeNull()
    expect(el.querySelectorAll('[data-slot="structured-error-card"]')).toHaveLength(1)

    // INV-V410-SEC5-05 (d72UiFixes preservation): No assistant_message after last user -> inlineError visible, duplicate notice suppressed
    const noAssistantEntries: TimelineEntry[] = [
      makeUserEntry(sessionId, 1, '直接失败的回合'),
      makeSystemNotice(sessionId, 2, 'backend_unavailable', 'The engine is temporarily unavailable.'),
    ]
    const transientErr = {
      session_id: sessionId,
      turn_id: 'turn-no-asst',
      error: {
        code: 'backend_unavailable' as const,
        message: 'The engine is temporarily unavailable.',
        retryable: true,
        recovery_action: { kind: 'retry' as const },
      },
    }
    expect(
      isInlineSessionErrorVisibleInChat({
        activeSessionError: transientErr,
        entries: noAssistantEntries,
      }),
    ).toBe(true)
    expect(
      shouldSuppressSystemNoticeEntry({
        entry: noAssistantEntries[1],
        snapshotEntries: noAssistantEntries,
        activeSessionError: transientErr,
      }),
    ).toBe(true)

    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sessionId]: { ...baseSnap, head_seq: 2, entries: noAssistantEntries },
        },
        sessionErrors: { ...s.sessionErrors, [sessionId]: transientErr },
      }))
    })
    await flushMicrotasks()
    const inlineCardNoAsst = el.querySelector('[data-slot="session-inline-error"]')
    const noticeRowNoAsst = el.querySelector('[data-entry-seq="2"] [data-slot="structured-error-card"]')
    expect(inlineCardNoAsst).not.toBeNull()
    expect(noticeRowNoAsst).toBeNull()
    expect(Boolean(inlineCardNoAsst) !== Boolean(noticeRowNoAsst)).toBe(true)
  })

  it('INV-V410-SEC5-06: localizes WORKSPACE_MODIFIED_FAILURE_RE rawDetails across all 7 locales, excludes diagnostic tokens from file list/body, preserves tokens verbatim on next line, and handles empty file list cleanly', async () => {
    const rawWithCause =
      'Turn failed after modifying workspace files (2): 春天/暮.txt, 春天/朝.txt [cause=acp_stop:cancelled]'
    const rawWithMultipleTokens =
      'Turn failed after modifying workspace files (2): src/a.ts, src/b.ts backend_transient:agy:gemini-4-neon committed_tools:2 [cause=acp_host_commit]'
    const rawEmptyFiles = 'Turn failed after modifying workspace files (1): [cause=acp_stop:cancelled]'

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await i18n.changeLanguage(locale)
      const parsed = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: rawWithCause,
        details: rawWithCause,
      })

      expect(parsed.reason).toContain('春天/暮.txt, 春天/朝.txt')
      expect(parsed.reason).not.toContain('[cause=')
      expect(parsed.rawDetails).not.toBeNull()
      expect(parsed.rawDetails).not.toContain('Turn failed after modifying workspace files')

      const lines = (parsed.rawDetails ?? '').split('\n')
      expect(lines).toHaveLength(2)
      expect(lines[0]).toBe(
        i18n.t('errors.turnFailedModifiedWorkspaceDetail', {
          count: 2,
          files: '春天/暮.txt, 春天/朝.txt',
        }),
      )
      expect(lines[0]).not.toContain('[cause=')
      expect(lines[1]).toBe('[cause=acp_stop:cancelled]')

      // Multiple diagnostic tokens are all stripped from body/files and preserved verbatim on line 2
      const parsedMulti = parseStructuredChatError({
        code: 'backend_unavailable',
        message: rawWithMultipleTokens,
        details: rawWithMultipleTokens,
      })
      expect(parsedMulti.reason).toContain('src/a.ts, src/b.ts')
      expect(parsedMulti.reason).not.toContain('backend_transient:')
      expect(parsedMulti.reason).not.toContain('committed_tools:')
      expect(parsedMulti.reason).not.toContain('[cause=')
      const multiLines = (parsedMulti.rawDetails ?? '').split('\n')
      expect(multiLines[0]).not.toContain('backend_transient:')
      expect(multiLines[1]).toContain('backend_transient:agy:gemini-4-neon')
      expect(multiLines[1]).toContain('committed_tools:2')
      expect(multiLines[1]).toContain('[cause=acp_host_commit]')

      // Empty file list omits trailing colon cleanly
      const parsedEmpty = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: rawEmptyFiles,
        details: rawEmptyFiles,
      })
      const emptyLines = (parsedEmpty.rawDetails ?? '').split('\n')
      expect(emptyLines[0]).not.toMatch(/[:：]\s*$/)
      expect(emptyLines[1]).toBe('[cause=acp_stop:cancelled]')
      expect(parsedEmpty.reason).not.toMatch(/[:：]\s*$/)

      // Toast formatting also strips machine tokens from paths
      const toastText = formatProtocolErrorMessage({
        code: 'policy_hard_refusal',
        message: rawWithCause,
        details: rawWithCause,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
      expect(toastText).toContain('春天/暮.txt, 春天/朝.txt')
      expect(toastText).not.toContain('[cause=')
    }
  })

  it('INV-V410-SEC5-07: renders assistant-tools-only-note ONLY on committed, non-folded, non-failed, empty-text, no-thinking, all-committed receipt rows', async () => {
    const { sessionId } = await setupDemoStore('zh-CN')
    const bots = useAppStore.getState().bots
    const committedA: ToolReceiptSummary = {
      call_id: 'c-ok-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Native workspace edit',
      affected_target: 'a.txt',
    }
    const committedB: ToolReceiptSummary = {
      call_id: 'c-ok-2',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Native workspace edit',
      affected_target: 'b.txt',
    }
    const failedReceipt: ToolReceiptSummary = {
      call_id: 'c-fail-1',
      tool_name: 'native_permission_denied',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'PolicyDenied: Workspace permission boundary',
      affected_target: null,
    }
    const unknownReceipt: ToolReceiptSummary = {
      call_id: 'c-unk-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'outcome_unknown',
      summary: 'Unverified native write/command outcome — read-only reconciliation required',
      affected_target: 'c.txt',
    }

    const entries: TimelineEntry[] = [
      // Turn 1: Valid pure-committed empty-text tools-only row -> MUST render note
      makeUserEntry(sessionId, 1, '写两个文件'),
      makeAssistantEntry(sessionId, 2, 't-ok', { text: '', tool_receipts: [committedA, committedB] }),
      // Turn 2: Failed recovery row (followed by failure SystemNotice) -> MUST NOT render note
      makeUserEntry(sessionId, 3, '写两个文件但中断'),
      makeAssistantEntry(sessionId, 4, 't-fail-rec', { text: '', tool_receipts: [committedA, committedB] }),
      makeSystemNotice(
        sessionId,
        5,
        'policy_hard_refusal',
        'Turn failed after modifying workspace files (2): a.txt, b.txt [cause=acp_stop:cancelled]',
      ),
      // Turn 3: Folded / thinking row -> MUST NOT render note
      makeUserEntry(sessionId, 6, '思考并执行'),
      makeAssistantEntry(sessionId, 7, 't-think', {
        text: '',
        reasoning_summary: { summary_text: '先检查目标路径', duration_ms: 800, tok_per_sec: 42 },
        tool_receipts: [committedA],
      }),
      // Turn 4: Denied / failed receipt -> MUST NOT render note
      makeUserEntry(sessionId, 8, '越权写入'),
      makeAssistantEntry(sessionId, 9, 't-denied', { text: '', tool_receipts: [committedA, failedReceipt] }),
      // Turn 5: Unknown outcome receipt -> MUST NOT render note
      makeUserEntry(sessionId, 10, '未知写入'),
      makeAssistantEntry(sessionId, 11, 't-unknown', { text: '', tool_receipts: [unknownReceipt] }),
      // Turn 6: Non-empty text row -> MUST NOT render note
      makeUserEntry(sessionId, 12, '写入并总结'),
      makeAssistantEntry(sessionId, 13, 't-text', { text: '已完成写入。', tool_receipts: [committedA] }),
    ]

    const el = await mountNode(
      <div>
        <ChatMessageList
          entries={entries}
          sessionId={sessionId}
          isGroupChat={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
        <LiveTurnMessageItem
          liveTurn={{
            turn_id: 't-streaming',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [committedA],
            text: '',
          }}
          sessionId={sessionId}
          isGroupChat={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
        />
      </div>,
    )
    await flushMicrotasks()

    const okRow = el.querySelector('[data-entry-seq="2"]')!
    const okNote = okRow.querySelector('[data-slot="assistant-tools-only-note"]')
    expect(okNote).not.toBeNull()
    expect(okNote!.textContent).toBe('已完成 2 项操作，模型未返回额外文字说明。')
    expect(okNote!.className).toContain('text-[12px]')
    expect(okNote!.className).toContain('text-ink-3')

    // Zero false renders across all non-qualifying rows
    expect(el.querySelector('[data-entry-seq="4"] [data-slot="assistant-tools-only-note"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="7"] [data-slot="assistant-tools-only-note"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="9"] [data-slot="assistant-tools-only-note"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="11"] [data-slot="assistant-tools-only-note"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="13"] [data-slot="assistant-tools-only-note"]')).toBeNull()
    expect(el.querySelector('[data-slot="live-turn"] [data-slot="assistant-tools-only-note"]')).toBeNull()

    // Direct ChatMessageItem with hasTurnFailureNotice=true also suppresses note
    const directEl = await mountNode(
      <ChatMessageItem
        entry={entries[1]}
        sessionId={sessionId}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="cross"
        retryPrompt={null}
        hasTurnFailureNotice
        liveTurnActive={false}
        switched={false}
        bots={bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    expect(directEl.querySelector('[data-slot="assistant-tools-only-note"]')).toBeNull()
  })

  it('INV-V410-SEC5-08 & 09: enforces 7-locale exact key & placeholder symmetry (3,116 keys each), 0 FORBIDDEN_RE / jargon hits, and 0 Latin CJK leaks', () => {
    const enFlat = flattenKeys(enLocale)
    const enKeyList = Object.keys(enFlat).sort()
    expect(enKeyList).toHaveLength(3116)

    const newKeys = ['errors.turnFailedModifiedWorkspaceDetail', 'chat.toolsCompletedSummary'] as const
    for (const key of newKeys) {
      expect(enFlat[key]).toBeTruthy()
    }

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `key count mismatch for ${locale}`).toHaveLength(3116)
      expect(keys, `key set mismatch for ${locale}`).toEqual(enKeyList)

      for (const key of newKeys) {
        const val = flat[key]
        expect(val, `${locale}.${key} empty`).toBeTruthy()
        expect(extractPlaceholders(val), `${locale}.${key} placeholders`).toEqual(
          extractPlaceholders(enFlat[key]),
        )
        expect(FORBIDDEN_RE.test(val), `${locale}.${key} hit FORBIDDEN_RE: ${val}`).toBe(false)
        expect(JARGON_RE.test(val), `${locale}.${key} hit JARGON_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${key} leaked CJK: ${val}`).toBe(false)
        }
      }
    }
  })
})

describe('V410 §6 (INV-V410-SEC6-03..07): CM6 flex scroll, 0-rebuild line jumps, same-file IPC skip, RepoMap routing & @container IdeStatusBar', () => {
  it('INV-V410-SEC6-03, 04, 05, 06: preserves exact col positioning, flex-col cm6 host & theme flex rules, requestMeasure + focus + post-focus rAF + 250ms single ResizeObserver recenter, and 0 gutter/lint compartment rebuilds on line jump', async () => {
    const lines = Array.from({ length: 60 }, (_, idx) =>
      idx === 34
        ? '  const rotatedPoint = rotate(pt, angle); // line 35 col 21'
        : `const line_${idx + 1} = ${idx + 1};`,
    )
    const docText = lines.join('\n')

    // 1. Capture ResizeObserver instances and rAF callbacks deterministically
    type RoCb = (entries: Array<{ contentRect: { width: number; height: number } }>) => void
    const roInstances: Array<{
      cb: RoCb
      observed: Element[]
      disconnected: boolean
    }> = []
    class MockResizeObserver {
      private record: { cb: RoCb; observed: Element[]; disconnected: boolean }
      constructor(cb: RoCb) {
        this.record = { cb, observed: [], disconnected: false }
        roInstances.push(this.record)
      }
      observe(el: Element) {
        this.record.observed.push(el)
      }
      unobserve() {}
      disconnect() {
        this.record.disconnected = true
      }
    }
    vi.stubGlobal('ResizeObserver', MockResizeObserver)

    const rafQueue: Array<{ id: number; cb: FrameRequestCallback }> = []
    let rafSeq = 0
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb: FrameRequestCallback) => {
      const id = ++rafSeq
      rafQueue.push({ id, cb })
      return id
    })
    vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((id: number) => {
      const idx = rafQueue.findIndex((item) => item.id === id)
      if (idx >= 0) rafQueue.splice(idx, 1)
    })

    const flushRaf = async () => {
      const pending = rafQueue.splice(0, rafQueue.length)
      await act(async () => {
        for (const item of pending) {
          item.cb(performance.now())
        }
      })
    }

    vi.useFakeTimers()

    const surfaceRef = createRef<Cm6SurfaceHandle>()
    const stableDiagnostics: readonly never[] = []
    const el = await mountNode(
      <Cm6CodeSurface
        ref={surfaceRef}
        scopeKey="scope-sec6"
        relPath="core.js"
        value={docText}
        readOnly={false}
        highlightedLine={null}
        jumpTarget={null}
        diagnostics={stableDiagnostics}
        wordWrap={false}
        onChange={() => {}}
        onSelectSnippet={() => {}}
        onSaveShortcut={() => {}}
      />,
    )
    await flushRaf()

    // INV-V410-SEC6-04: [data-slot="ide-cm6-host"] flex-col min-h-0 overflow-hidden
    const cm6Host = el.querySelector<HTMLDivElement>('[data-slot="ide-cm6-host"]')!
    expect(cm6Host).not.toBeNull()
    expect(cm6Host.className).toContain('flex')
    expect(cm6Host.className).toContain('flex-col')
    expect(cm6Host.className).toContain('min-h-0')
    expect(cm6Host.className).toContain('min-w-0')
    expect(cm6Host.className).toContain('flex-1')
    expect(cm6Host.className).toContain('overflow-hidden')

    // Verify mounted hexagonEditorTheme injects flex: 1 1 0% & min-height: 0 on both .cm-editor (&) and .cm-scroller
    const injectedCss = Array.from(document.querySelectorAll('style'))
      .map((s) => s.textContent ?? '')
      .join('\n')
    expect(injectedCss).toMatch(/flex:\s*1 1 0%[\s\S]*?min-height:\s*0/)
    expect(injectedCss).toMatch(/\.cm-scroller\s*\{[\s\S]*?flex:\s*1 1 0%[\s\S]*?min-height:\s*0[\s\S]*?overflow:\s*auto/)

    const view = surfaceRef.current!.getView()!
    expect(view).not.toBeNull()

    // Spy on Compartment.prototype.reconfigure AFTER initial mount so we verify 0 rebuilds on line jump
    const reconfigureSpy = vi.spyOn(Compartment.prototype, 'reconfigure')
    const requestMeasureSpy = vi.spyOn(view, 'requestMeasure')
    const focusSpy = vi.spyOn(view, 'focus')
    const dispatchSpy = vi.spyOn(view, 'dispatch')

    // Simulate WKWebView scrollTop reset to 0 after focus() while line 35 is at top=700..720 in a 300px viewport
    Object.defineProperty(view.scrollDOM, 'clientHeight', { value: 300, configurable: true })
    view.scrollDOM.scrollTop = 0
    vi.spyOn(view, 'lineBlockAt').mockReturnValue({
      top: 700,
      bottom: 720,
      height: 20,
      from: 0,
      to: 0,
      length: 0,
      type: 0,
      widget: null,
      widgetLineBreaks: 0,
    } as ReturnType<EditorView['lineBlockAt']>)

    roInstances.length = 0

    // Trigger jump to line 35 col 21 alongside highlightedLine=35
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Cm6CodeSurface
            ref={surfaceRef}
            scopeKey="scope-sec6"
            relPath="core.js"
            value={docText}
            readOnly={false}
            highlightedLine={35}
            jumpTarget={{ path: 'core.js', line: 35, col: 21, nonce: 101 }}
            diagnostics={stableDiagnostics}
            wordWrap={false}
            onChange={() => {}}
            onSelectSnippet={() => {}}
            onSaveShortcut={() => {}}
          />
        </TooltipProvider>,
      )
    })

    // INV-V410-SEC6-06: ZERO Compartment.reconfigure calls on line jump (0 gutterCompRef / lintCompRef rebuilds)
    expect(reconfigureSpy).not.toHaveBeenCalled()

    // INV-V410-SEC6-03: Exact V48-TAIL7 { anchor: colPos, head: colPos } (col 21, NOT lineObj.to)
    const line35 = view.state.doc.line(35)
    const expectedColPos = line35.from + 20
    expect(view.state.selection.main.anchor).toBe(expectedColPos)
    expect(view.state.selection.main.head).toBe(expectedColPos)
    expect(view.state.selection.main.head).not.toBe(line35.to)

    // INV-V410-SEC6-05: requestMeasure + focus invoked immediately
    expect(requestMeasureSpy).toHaveBeenCalled()
    expect(focusSpy).toHaveBeenCalled()

    // Post-focus rAF detects block (700..720) outside [0, 300] and recenters scrollTop to 700 - (300-20)/2 = 560
    await flushRaf()
    expect(view.scrollDOM.scrollTop).toBe(560)

    // ResizeObserver active for 250ms performs at most ONE recenter if viewport resizes
    expect(roInstances.length).toBeGreaterThanOrEqual(1)
    const jumpRo = roInstances[roInstances.length - 1]
    expect(jumpRo.disconnected).toBe(false)

    // Simulate viewport shrink/reset causing line to drift out again, then trigger resize twice
    view.scrollDOM.scrollTop = 0
    dispatchSpy.mockClear()
    await act(async () => {
      jumpRo.cb([{ contentRect: { width: 420, height: 520 } }])
    })
    expect(view.scrollDOM.scrollTop).toBe(560)
    expect(jumpRo.disconnected).toBe(true)

    const dispatchesAfterFirstResize = dispatchSpy.mock.calls.length
    view.scrollDOM.scrollTop = 0
    await act(async () => {
      jumpRo.cb([{ contentRect: { width: 420, height: 600 } }])
    })
    expect(dispatchSpy.mock.calls.length).toBe(dispatchesAfterFirstResize)

    // Verify 250ms timer disconnects an un-fired ResizeObserver cleanly
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <Cm6CodeSurface
            ref={surfaceRef}
            scopeKey="scope-sec6"
            relPath="core.js"
            value={docText}
            readOnly={false}
            highlightedLine={10}
            jumpTarget={{ path: 'core.js', line: 10, col: 5, nonce: 102 }}
            diagnostics={stableDiagnostics}
            wordWrap={false}
            onChange={() => {}}
            onSelectSnippet={() => {}}
            onSaveShortcut={() => {}}
          />
        </TooltipProvider>,
      )
    })
    const secondRo = roInstances[roInstances.length - 1]
    expect(secondRo.disconnected).toBe(false)
    await act(async () => {
      vi.advanceTimersByTime(260)
    })
    expect(secondRo.disconnected).toBe(true)
    expect(reconfigureSpy).not.toHaveBeenCalled()
  })

  it('INV-V410-SEC6-05: openFileAtLocation skips redundant openWorkspaceFile IPC on already-loaded active file and IdeEditorPane routes RepoMapDrawer onOpenPath through openFileAtLocation', async () => {
    const { demo, sessionId, scopeId } = await setupDemoStore('zh-CN')
    demo.upsertDemoWorkspaceFileForTest(
      'core.js',
      Array.from({ length: 40 }, (_, i) => `export const line${i + 1} = ${i + 1};`).join('\n'),
    )

    // First load opens via openWorkspaceFile IPC
    const openSpy = vi.spyOn(useAppStore.getState(), 'openWorkspaceFile')
    await act(async () => {
      useAppStore.getState().syncIdeWorkspaceScope(scopeId)
      const ok = await useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'core.js', 7, 9)
      expect(ok).toBe(true)
    })
    expect(openSpy).toHaveBeenCalledTimes(1)
    const firstNonce = useAppStore.getState().ideJumpTarget?.nonce ?? 0
    expect(useAppStore.getState().ideJumpTarget).toEqual({ path: 'core.js', line: 7, nonce: firstNonce })
    expect(useAppStore.getState().ideJumpColTarget).toEqual({ path: 'core.js', line: 7, col: 9, nonce: firstNonce })

    // Second jump to same already-loaded active file without error SKIPS openWorkspaceFile IPC
    // and updates ideJumpTarget / ideJumpColTarget / nonce synchronously
    openSpy.mockClear()
    let jumpPromise: Promise<boolean>
    await act(async () => {
      jumpPromise = useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'core.js', 35, 21)
      // Synchronous update already visible BEFORE awaiting!
      const syncJump = useAppStore.getState().ideJumpTarget
      const syncCol = useAppStore.getState().ideJumpColTarget
      expect(syncJump?.line).toBe(35)
      expect(syncJump?.nonce).toBeGreaterThan(firstNonce)
      expect(syncCol?.col).toBe(21)
      expect(await jumpPromise).toBe(true)
    })
    expect(openSpy).not.toHaveBeenCalled()

    // When the active file has a load error, openFileAtLocation MUST NOT skip openWorkspaceFile IPC
    await act(async () => {
      useAppStore.setState((s) => ({
        ideFileErrorByPath: { ...s.ideFileErrorByPath, 'core.js': 'disk read failed' },
      }))
      await useAppStore.getState().openFileAtLocation(sessionId, scopeId, 'core.js', 12, 3)
    })
    expect(openSpy).toHaveBeenCalledTimes(1)

    // Verify RepoMapDrawer inside IdeEditorPane routes clicks via openFileAtLocation
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_repo_map') {
        return {
          op: 'repo_map_snapshot',
          snapshot: {
            workspace_scope_id: scopeId,
            head_oid: 'a126caa',
            total_estimated_tokens: 42,
            used_warm_lsp: false,
            generated_at_ms: Date.now(),
            static_segment: {
              kind: 'static_l1',
              content: 'core.js:7: const rotate = ([x, y], angle) => [x, y]',
              estimated_tokens: 42,
              file_count: 1,
            },
          },
        }
      }
      return origQuery(req)
    })

    const openAtLocSpy = vi.spyOn(useAppStore.getState(), 'openFileAtLocation')
    await act(async () => {
      useAppStore.getState().setRepoMapDrawerOpen(true)
    })
    const ideEl = await mountNode(<IdeEditorPane />)
    await flushMicrotasks(12)

    const repoMapLineBtn = ideEl.querySelector<HTMLButtonElement>('[data-repomap-entry="core.js"]')
    expect(repoMapLineBtn).not.toBeNull()
    await act(async () => {
      repoMapLineBtn!.click()
    })
    await flushMicrotasks()
    expect(openAtLocSpy).toHaveBeenCalledWith(sessionId, scopeId, 'core.js', 7)
  })

  it('INV-V410-SEC6-07: IdeStatusBar uses @container overflow-hidden, @[520px]/@[420px] container breakpoints, left-group min-w-0 overflow-hidden, BranchWorktreePopover min-w-0, and shrink-0 problem/cursor groups', async () => {
    const { sessionId, scopeId } = await setupDemoStore('en')
    const gitWorkspace = useAppStore
      .getState()
      .sessions.find((s) => s.session_id === sessionId)!.workspace

    const el = await mountNode(
      <IdeStatusBar
        branchName="feature/very-long-worktree-branch-name-for-narrow-split-pane"
        headOid="a126caa"
        isGitRepo
        isWorktree
        branchSlot={
          <BranchWorktreePopover
            sessionId={sessionId}
            scopeId={scopeId}
            workspace={gitWorkspace}
            isActiveTurnRunning={false}
            hasUnsavedIdeDrafts={false}
            onSaveAllDrafts={async () => true}
            onOpenSourceControl={() => {}}
          />
        }
        problemCount={3}
        errorCount={1}
        warningCount={2}
        problemsOpen={false}
        onToggleProblems={() => {}}
        cursorLine={35}
        cursorCol={21}
        showCursor
        wordWrap={false}
        largeFileGuardActive={false}
        languageLabel="JavaScript"
        hasActiveFile
        onOpenGotoLine={() => {}}
        onToggleWordWrap={() => {}}
      />,
    )

    const bar = el.querySelector<HTMLDivElement>('[data-slot="ide-status-bar"]')!
    expect(bar).not.toBeNull()
    expect(bar.className).toContain('@container')
    expect(bar.className).toContain('overflow-hidden')

    const leftGroup = bar.firstElementChild as HTMLDivElement
    expect(leftGroup.className).toContain('min-w-0')
    expect(leftGroup.className).toContain('overflow-hidden')

    const branchTrigger = bar.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!
    expect(branchTrigger).not.toBeNull()
    expect(branchTrigger.className).toContain('min-w-0')

    const problemsBtn = bar.querySelector<HTMLButtonElement>('[data-ide-status-problems]')!
    expect(problemsBtn).not.toBeNull()
    expect(problemsBtn.className).toContain('shrink-0')

    const rightGroup = bar.lastElementChild as HTMLDivElement
    expect(rightGroup.className).toContain('shrink-0')

    const cursorBtn = bar.querySelector<HTMLButtonElement>('[data-ide-status-cursor]')!
    expect(cursorBtn).not.toBeNull()
    expect(cursorBtn.className).toContain('shrink-0')

    // Secondary metadata uses Tailwind v4 container breakpoints instead of viewport `sm:`
    const barHtml = bar.innerHTML
    expect(barHtml).toContain('hidden @[520px]:inline')
    expect(barHtml).toContain('hidden @[420px]:inline')
    expect(barHtml).not.toContain('hidden sm:inline')
  })
})
