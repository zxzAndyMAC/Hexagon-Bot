// V42-CURE-UI Regression Suite:
// Covers all 9 frontend/UX cures (V42-P0-1 & V42-P1-1..9) + X-Hexagon-Locale Tauri invoke sync.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  CommandRequest,
  CommandResponse,
  DiffFileEntry,
  FrameId,
  Group,
  QueryRequest,
  QueryResponse,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import type { HexClient } from '@/transport/client'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import { demoSha256Hex } from '@/transport/demoW3Seed'
import { useAppStore } from '@/store'
import { DRAFT_DEBOUNCE_MS } from '@/stores/draftPersistence'
import { filterRepoMapMentionedPaths } from '@/stores/codeIntelPulseSlice'
import { clampOverlayPickCoord } from '@/stores/visualOverlaySlice'
import { DEFAULT_BROWSER_VIEWPORT } from '@/lib/browserViewport'
import { parseStructuredChatError } from '@/lib/formatProtocolError'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
import {
  extractMarkdownInlineFingerprints,
  promoteStandaloneSvgBlocks,
  resetInlineArtifactPoolForTest,
} from '@/components/artifacts/inlineArtifactPool'
import { TooltipProvider } from '@/components/ui/tooltip'
import { GroupChatHeaderControls } from '@/components/chat/GroupChatOverlays'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { BrowserCuaSidecar } from '@/components/views/BrowserCuaSidecar'
import { VisualOverlayCanvas } from '@/components/browser/VisualOverlayCanvas'
import { IdeStatusBar } from '@/components/views/ide/IdeStatusBar'
import { IdeDiffSurface } from '@/components/views/ide/IdeDiffSurface'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { WorkspaceSetPanel } from '@/components/views/WorkspaceSetPanel'
import { MarkdownBody } from '@/components/MarkdownBody'
import { CandidateInterviewStage } from '@/components/hiring/CandidateInterviewStage'
import { HiringSuggestionCard } from '@/components/hiring/HiringSuggestionCard'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import i18n, { setLang } from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLElement | null = null
let root: Root | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  if (!host) {
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
  }
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

async function unmountNode(): Promise<void> {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
}

async function flushMicrotasks(rounds = 6): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

async function setupDemo(): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

function makeLiveWrapper(demo: DemoTransport): HexClient {
  return new Proxy(demo as unknown as HexClient, {
    get(target, prop, receiver) {
      if (prop === 'mode') return 'tauri' as const
      const val = Reflect.get(target, prop, receiver)
      return typeof val === 'function' ? val.bind(target) : val
    },
  })
}

beforeEach(async () => {
  localStorage.clear()
  resetInlineArtifactPoolForTest()
  await act(async () => {
    await i18n.changeLanguage('en')
  })
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('V42-CURE-UI Regression Suite', () => {
  it('1. V42-P0-1: GroupChatOverlays mounts listGroupTasks + subscribeGroupTasks while drawer is closed (0 -> N live badge) and renders coordinator badge', async () => {
    const demo = await setupDemo()
    const querySpy = vi.spyOn(demo, 'query')
    const subSpy = vi.spyOn(demo, 'subscribe')
    const st = useAppStore.getState()
    const leadBot = st.bots[0]!
    const specialistBot = st.bots[1] ?? leadBot
    const sid = st.activeSessionId!
    const group: Group = {
      group_id: 'grp-v42-coord',
      display_name: 'Sound Coord Squad',
      color_token: 'blue',
      member_bot_ids: [leadBot.bot_id, specialistBot.bot_id].filter((v, i, arr) => arr.indexOf(v) === i),
      policy: {
        routing_mode: { kind: 'lead_bot', lead_bot_id: leadBot.bot_id },
        max_bot_hops: 3,
      },
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }

    const el = await mountNode(<GroupChatHeaderControls group={group} sessionId={sid} />)
    await flushMicrotasks()

    // Even with drawer closed, listGroupTasks and subscribeGroupTasks MUST be called
    expect(el.querySelector('[data-slot="group-tasks-drawer"]')).toBeNull()
    expect(querySpy.mock.calls.some(([q]) => q.op === 'list_group_tasks' && q.group_id === group.group_id)).toBe(true)
    expect(subSpy.mock.calls.some(([t]) => t.kind === 'group_tasks' && t.group_id === group.group_id)).toBe(true)

    // Coordinator creates a task -> live header badge updates 0 -> 1 without opening drawer
    await act(async () => {
      await useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        sessionId: sid,
        title: 'Synthesize rain ambiance',
        doneMeans: 'WAV verified',
        status: 'in_progress',
        priority: 'high',
        ownerBotId: specialistBot.bot_id,
      })
    })
    const badge = el.querySelector('[data-group-tasks-badge]')
    expect(badge).not.toBeNull()
    expect(badge!.textContent?.trim()).toBe('1')

    // Opening member popover renders Coordinator badge strictly on lead_bot_id
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-group-members-trigger]')!.click()
    })
    expect(el.querySelector(`[data-group-coordinator-badge="${leadBot.bot_id}"]`)).not.toBeNull()
    if (specialistBot.bot_id !== leadBot.bot_id) {
      expect(el.querySelector(`[data-group-coordinator-badge="${specialistBot.bot_id}"]`)).toBeNull()
    }
  })

  it('2. V42-P1-1: RightWorkbench keeps BrowserCuaSidecar mounted on browser->ide->browser (0 close), closes once on tab close; empty origin shows hint; overlay clamps coords, deduplicates picks, computes SHA-256, enables pure-brush manual send with 0 auto-send', async () => {
    const demo = await setupDemo()
    const cmdSpy = vi.spyOn(demo, 'command')
    const sid = useAppStore.getState().activeSessionId!

    await act(async () => {
      useAppStore.getState().openWorkbenchTab('browser')
    })
    const wbEl = await mountNode(<RightWorkbench />)
    await flushMicrotasks()

    expect(wbEl.querySelector('[data-slot="browser-sidecar"]')).not.toBeNull()
    cmdSpy.mockClear()

    // Switch browser -> ide -> browser: 0 close_browser_session calls, BrowserCuaSidecar stays mounted (hidden while on ide)
    await act(async () => {
      useAppStore.getState().openWorkbenchTab('ide')
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
    expect(wbEl.querySelector('[data-slot="workbench-browser-keepalive"]')?.classList.contains('hidden')).toBe(true)

    await act(async () => {
      useAppStore.getState().openWorkbenchTab('browser')
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(0)
    expect(wbEl.querySelector('[data-slot="workbench-browser-keepalive"]')?.classList.contains('hidden')).toBe(false)

    // Explicitly closing the browser tab dispatches close_browser_session exactly once
    const browserTab = useAppStore.getState().workbenchTabs.find((t) => t.kind === 'browser')!
    await act(async () => {
      useAppStore.getState().closeWorkbenchTab(browserTab.id)
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.filter(([c]) => c.op === 'close_browser_session')).toHaveLength(1)

    // Test empty origin ("") shows data-browser-about-blank-hint + overlaid visual-overlay-svg over frame img + SHA-256 ref + document_epoch sync
    await unmountNode()
    const frameId: FrameId = { session_id: sid, target_generation: 1, document_epoch: 19, sequence: 2 }
    const sidecarEl = await mountNode(<BrowserCuaSidecar />)
    await flushMicrotasks()
    await act(async () => {
      useAppStore.setState({
        browserSessionId: sid,
        browserLifecycle: 'ready',
        browserUrl: 'http://127.0.0.1:41357/',
        browserAnnotateMode: true,
        browserFrame: {
          frame_id: frameId,
          origin: '',
          viewport: DEFAULT_BROWSER_VIEWPORT,
          viewport_box: { x: 0, y: 0, width: 1280, height: 750 },
          png_byte_len: 128,
          captured_at_ms: Date.now(),
        },
        browserFrameBlobUrl: 'blob:v42-frame',
      })
    })
    await flushMicrotasks()

    expect(sidecarEl.querySelector('[data-browser-about-blank-hint]')).not.toBeNull()
    expect(useAppStore.getState().visualDocumentEpoch).toBe(19)
    const frameStage = sidecarEl.querySelector('[data-slot="browser-frame-stage"]')!
    expect(frameStage.querySelector('[data-browser-frame-img]')).not.toBeNull()
    expect(frameStage.querySelector('[data-slot="visual-overlay-svg"]')).not.toBeNull()

    // Edge pick clamp: permille 1000 MUST clamp strictly < vw (vw - 0.5)
    expect(clampOverlayPickCoord(1000, 1280)).toBe(1279.5)
    expect(clampOverlayPickCoord(0, 1280)).toBe(0.5)

    // Repeated pick of same element deduplicates in place
    const origCmd = DemoTransport.prototype.command.bind(demo)
    const shaHex = demoSha256Hex('pure-brush-png')
    cmdSpy.mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'pick_browser_element') {
        return {
          op: 'browser_element_picked',
          session_id: sid,
          element: {
            trust: 'untrusted_web_content',
            frame_id: frameId,
            document_epoch: 19,
            css_selector: 'button#primary',
            tag: 'button',
            bbox: { x: 40, y: 50, width: 120, height: 36 },
            style_sheet_id: 'ss-1',
            requires_human_confirmation: true,
          },
        }
      }
      if (req.op === 'submit_visual_annotation_bundle') {
        return {
          op: 'visual_annotation_bundle_accepted',
          session_id: sid,
          document_epoch: req.bundle.document_epoch,
          element_count: (req.bundle.elements ?? []).length,
        }
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().pickBrowserElement(sid, frameId, { x: 60.5, y: 60.5, width: 1280, height: 750 })
      await useAppStore.getState().pickBrowserElement(sid, frameId, { x: 60.5, y: 60.5, width: 1280, height: 750 })
    })
    expect(useAppStore.getState().pickedElements).toHaveLength(1)

    // Pure brush (0 picked elements + SHA-256 screenshot ref) enforces contract §2.2 invariants:
    // 1. Stroke anchored_element_indices strictly [] (never [1]) at creation & on wire
    // 2. Cursor sample target_ref_idx strictly null (never 1) at creation & on wire
    // 3. Send disabled/guarded when brush screenshot_ref is missing/invalid; enabled when valid 64-hex SHA-256
    // 4. Pure CSS diffs with 0 elements & 0 brush strokes disabled in UI & rejected in slice
    await unmountNode()
    await act(async () => {
      useAppStore.getState().clearPickedElements()
      useAppStore.getState().clearCursorTrace()
      useAppStore.getState().syncVisualDocumentEpoch(19)
      useAppStore.getState().setBrushScreenshotRef(null)
      useAppStore.setState({
        cssDiffPatch: {
          trust: 'untrusted_web_content',
          document_epoch: 19,
          entries: [
            {
              ref_index: 1,
              selector: 'button#primary',
              property: 'color',
              before: '#000000',
              after: '#2563eb',
            },
          ],
          inline_style_fallback: false,
          requires_human_confirmation: true,
        },
      })
    })
    cmdSpy.mockClear()
    const canvasEl = await mountNode(
      <VisualOverlayCanvas sessionId={sid} frameId={frameId} viewportWidth={1280} viewportHeight={750} />,
    )
    // Invariant 4: 0 elements + 0 brush strokes + non-empty cssDiffs -> Send disabled & slice rejects
    const sendBtnCssOnly = canvasEl.querySelector<HTMLButtonElement>('[data-visual-send-btn]')!
    expect(sendBtnCssOnly.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      const ok = await useAppStore.getState().submitVisualAnnotationBundle(sid, true)
      expect(ok).toBe(false)
    })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'submit_visual_annotation_bundle')).toBe(false)

    // Invariant 1 & 2 & 3 (missing screenshot hash -> disabled & rejected; valid SHA-256 -> enabled & accepted)
    await act(async () => {
      useAppStore.getState().addBrushStroke(
        {
          kind: { kind: 'freehand' },
          points: [{ x_permille: 100, y_permille: 120 }, { x_permille: 220, y_permille: 240 }],
          anchored_element_indices: [1],
        },
        { width: 1280, height: 750 },
      )
      useAppStore.getState().recordCursorSample({
        t_ms: 0,
        x_permille: 100,
        y_permille: 120,
        kind: 'click',
        target_ref_idx: 1,
      })
      useAppStore.getState().setCursorKeyframes([
        { t_ms: 0, reason: 'click', asset_ref: shaHex },
        { t_ms: 20, reason: 'click', asset_ref: shaHex },
        { t_ms: 40, reason: 'click', asset_ref: shaHex },
      ])
    })
    // Stroke anchor strictly [] & cursor target omitted (undefined) when pickedElements.length === 0
    expect(useAppStore.getState().brushStrokes[0]?.anchored_element_indices).toEqual([])
    expect(useAppStore.getState().cursorSamples[0]?.target_ref_idx).toBeUndefined()
    // Missing screenshot_ref -> Send disabled & slice rejects
    expect(canvasEl.querySelector<HTMLButtonElement>('[data-visual-send-btn]')!.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      const ok = await useAppStore.getState().submitVisualAnnotationBundle(sid, true)
      expect(ok).toBe(false)
    })

    // Populate valid 64-hex SHA-256 screenshot_ref -> Send enabled, zero auto-send, wire payload matches 088527ee
    await act(async () => {
      useAppStore.getState().setBrushScreenshotRef(shaHex)
    })
    const sendBtn = canvasEl.querySelector<HTMLButtonElement>('[data-visual-send-btn]')!
    expect(sendBtn.getAttribute('aria-disabled')).toBeNull()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'submit_visual_annotation_bundle')).toBe(false)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)

    await act(async () => {
      sendBtn.click()
    })
    const submitCall = cmdSpy.mock.calls.find(([c]) => c.op === 'submit_visual_annotation_bundle')?.[0]
    expect(submitCall && submitCall.op === 'submit_visual_annotation_bundle' && submitCall.human_confirmed).toBe(true)
    expect(submitCall && submitCall.op === 'submit_visual_annotation_bundle' && submitCall.bundle.elements).toEqual([])
    expect(submitCall && submitCall.op === 'submit_visual_annotation_bundle' && submitCall.bundle.css_diffs).toBeUndefined()
    expect(submitCall && submitCall.op === 'submit_visual_annotation_bundle' && submitCall.bundle.brush?.screenshot_ref).toBe(shaHex)
    expect(
      submitCall &&
        submitCall.op === 'submit_visual_annotation_bundle' &&
        submitCall.bundle.brush?.strokes?.[0]?.anchored_element_indices,
    ).toEqual([])
    expect(
      submitCall &&
        submitCall.op === 'submit_visual_annotation_bundle' &&
        submitCall.bundle.cursor_trace?.samples?.[0]?.target_ref_idx,
    ).toBeUndefined()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'send_message')).toBe(false)
  })

  it('3. V42-P1-2/3: filterRepoMapMentionedPaths filters non-indexable/virtual/high-risk paths & caps at 64; IdeStatusBar hides cursor in Preview/Diff mode', async () => {
    const noisyPaths: string[] = [
      '.hexagon/skills/forest-bell/SKILL.md',
      '.hexagon/hooks.json',
      'attached/local-preview/notes.md',
      '.env.local',
      '../escape.ts',
      'node_modules/pkg/index.ts',
      'src/main.rs',
      'ui/src/App.tsx',
      'README.md',
      'index.html',
      ...Array.from({ length: 80 }, (_, idx) => `src/mod_${idx}.ts`),
    ]
    const filtered = filterRepoMapMentionedPaths(noisyPaths)
    expect(filtered).toHaveLength(64)
    expect(filtered).toContain('src/main.rs')
    expect(filtered).toContain('ui/src/App.tsx')
    expect(filtered.some((p) => p.includes('.hexagon'))).toBe(false)
    expect(filtered.some((p) => p.startsWith('attached/'))).toBe(false)
    expect(filtered.some((p) => p.endsWith('.md') || p.endsWith('.html'))).toBe(false)
    expect(filtered.some((p) => p.includes('.env') || p.includes('..') || p.includes('node_modules'))).toBe(false)

    // IdeStatusBar hides cursor readout when showCursor=false (Markdown Preview / Diff mode)
    const statusEl = await mountNode(
      <IdeStatusBar
        branchName="main"
        isGitRepo
        cursorLine={37}
        cursorCol={53}
        showCursor={false}
        wordWrap={false}
        largeFileGuardActive={false}
        languageLabel="Markdown"
        hasActiveFile
        onOpenGotoLine={() => {}}
        onToggleWordWrap={() => {}}
      />,
    )
    expect(statusEl.querySelector('[data-ide-status-cursor]')).toBeNull()
    expect(statusEl.textContent).not.toContain('37')
    expect(statusEl.textContent).not.toContain('53')
  })

  it('4. V42-P1-4: 5 consecutive single-window edit->save->send->re-edit rounds produce 0 false conflicts while genuine 2-window non-empty conflict still opens merge bar', async () => {
    vi.useFakeTimers()
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const live = makeLiveWrapper(demo)
    let serverRev = 0
    let serverText = ''
    let serverWriter = ''

    const origCmd = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'save_session_draft') {
        if ((req.base_revision ?? 0) !== serverRev) {
          return {
            op: 'session_draft_conflict',
            conflict: {
              session_id: req.session_id,
              server_revision: serverRev,
              server_text: serverText,
              server_stashed_text: null,
              server_writer_window_id: serverWriter,
              server_updated_at_ms: Date.now(),
            },
          }
        }
        serverRev += 1
        serverText = req.text
        serverWriter = req.window_id ?? ''
        return {
          op: 'session_draft_saved',
          session_id: req.session_id,
          updated_at_ms: Date.now(),
          attachment_count: 0,
          revision: serverRev,
          cleared: false,
        }
      }
      return origCmd(req)
    })
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_session_draft') {
        return {
          op: 'session_draft',
          draft: serverRev > 0
            ? {
                session_id: req.session_id,
                text: serverText,
                stashed_text: null,
                attachments: [],
                revision: serverRev,
                writer_window_id: serverWriter,
                updated_at_ms: Date.now(),
              }
            : null,
        }
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    // 5 consecutive single-window cycles: edit -> save -> server retire_draft (rev += 1, cleared=true, writer='') -> send accepted -> re-edit
    for (let round = 1; round <= 5; round += 1) {
      await act(async () => {
        useAppStore.getState().setSessionDraft(sid, `Single window round ${round}`)
        vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS)
      })
      await flushMicrotasks()
      expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()

      // Simulate daemon retire_draft incrementing revision monotonically with empty content & empty writer_window_id
      serverRev += 1
      serverText = ''
      serverWriter = ''
      await act(async () => {
        useAppStore.getState().onSessionDraftSendAccepted(sid)
        // Even if the user types immediately before or after session_draft_updated(cleared: true, writer: '')
        useAppStore.getState().applyStreamDelta({
          kind: 'session_draft_updated',
          session_id: sid,
          revision: serverRev,
          writer_window_id: '',
          updated_at_ms: Date.now(),
          cleared: true,
          seq: 100 + round,
        })
      })
      expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()
    }
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(10)

    // Genuine 2-window non-empty concurrent edit MUST still trigger DraftConflictMergeBar (P0-VETO-04)
    serverRev += 1
    serverText = 'Edited in remote window B'
    serverWriter = '0194f000-0000-7000-8000-bbbbbbbbbbbb'
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Local concurrent edit in window A')
      vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_text).toBe('Edited in remote window B')
  })

  it('5. V42-P1-5: unsupported vision error offers 1-click Switch engine CTA & ChatMessageItem forwards retrying to StructuredErrorCard', async () => {
    await setupDemo()
    const sid = useAppStore.getState().activeSessionId!

    const parsed = parseStructuredChatError({
      code: 'unsupported',
      message: 'This backend does not support image attachments',
      details: 'vision unsupported on text-only engine',
      backends: useAppStore.getState().backends,
    })
    expect(parsed.primaryAction?.kind).toBe('switch_backend')
    expect(parsed.primaryAction?.label).toBe('Switch engine')

    const noticeEntry: TimelineEntry = {
      seq: 42,
      session_id: sid,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'backend_unavailable',
        message: 'backend_transient:codex:gpt-5.3-codex',
      },
    }
    await act(async () => {
      useAppStore.setState({ sessionDeepOpPending: `retry:${sid}` })
    })
    const el = await mountNode(
      <ChatMessageItem
        entry={noticeEntry}
        sessionId={sid}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    const retryBtn = el.querySelector<HTMLButtonElement>('[data-retry-last-turn-btn]')!
    expect(retryBtn).not.toBeNull()
    expect(retryBtn.getAttribute('aria-busy')).toBe('true')
  })

  it('6. V42-P1-6: switchSessionToCliPty mounts lease.pty_session_id & subscribes pty_output; manual return sends exit_code=null and keeps retry on error', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!
    const subSpy = vi.spyOn(demo, 'subscribe')
    const cmdSpy = vi.spyOn(demo, 'command')

    await act(async () => {
      const lease = await useAppStore.getState().switchSessionToCliPty(sid, bot.bot_id)
      expect(lease?.pty_session_id).toBeTruthy()
    })
    const lease = useAppStore.getState().cliLeaseBySession[sid]!
    expect(useAppStore.getState().ptySession?.pty_session_id).toBe(lease.pty_session_id)
    expect(useAppStore.getState().ptySession?.state).toBe('running')
    expect(
      subSpy.mock.calls.some(([topic]) => topic.kind === 'pty_output' && topic.pty_session_id === lease.pty_session_id),
    ).toBe(true)

    const ptyEl = await mountNode(<PtyDrawer />)
    cmdSpy.mockClear()
    await act(async () => {
      ptyEl.querySelector<HTMLButtonElement>('[data-pty-return-to-chat-btn]')!.click()
    })
    const reconcileCall = cmdSpy.mock.calls.find(([c]) => c.op === 'reconcile_cli_pty_exit')?.[0]
    expect(reconcileCall && reconcileCall.op === 'reconcile_cli_pty_exit' && reconcileCall.exit_code).toBeNull()

    // Error state keeps lease bar & retry button visible
    await act(async () => {
      useAppStore.setState((s) => ({
        cliLeaseBySession: { ...s.cliLeaseBySession, [sid]: lease },
        cliLeasePhaseBySession: { ...s.cliLeasePhaseBySession, [sid]: 'error' },
        cliLeaseErrorBySession: {
          ...s.cliLeaseErrorBySession,
          [sid]: {
            code: 'internal',
            message: 'Reconcile retry needed',
            retryable: true,
            recovery_action: { kind: 'retry' },
          },
        },
      }))
    })
    expect(ptyEl.querySelector('[data-slot="pty-d61-lease-bar"]')).not.toBeNull()
    expect(ptyEl.querySelector('[data-pty-d61-lease-error]')).not.toBeNull()
    expect(ptyEl.querySelector<HTMLButtonElement>('[data-pty-return-to-chat-btn]')?.disabled).toBe(false)
  })

  it('7. V42-P1-7: WorkspaceSetPanel pins primaryScopeId when picking a linked repo head-inserts into boundWorkspaces[0]', async () => {
    await setupDemo()
    const origPrimary = useAppStore.getState().boundWorkspaces[0]!
    expect(origPrimary).toBeDefined()

    const newLinkedScope = {
      kind: 'directory' as const,
      scope_id: 'ws-linked-head-inserted',
      dir_hash: demoSha256Hex('linked-extra-repo'),
      display_name: 'linked-extra-repo',
    }
    const pickSpy = vi
      .spyOn(useAppStore.getState(), 'pickAndBindWorkspace')
      .mockImplementation(async () => {
        useAppStore.setState((s) => ({
          boundWorkspaces: [newLinkedScope, ...s.boundWorkspaces],
        }))
        return { status: 'bound', scope: newLinkedScope }
      })

    const el = await mountNode(<WorkspaceSetPanel />)
    await flushMicrotasks()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ws-set-pick-linked-btn]')!.click()
    })
    await flushMicrotasks()

    expect(pickSpy).toHaveBeenCalledTimes(1)
    expect(el.querySelector('[data-ws-set-primary-select]')?.textContent).toContain(origPrimary.display_name)
    expect(el.querySelector('[data-ws-set-draft-root]')).not.toBeNull()
  })

  it('8. V42-P1-8: promoteStandaloneSvgBlocks promotes standalone <svg> & <?xml SVG into InlineArtifactPreviewCard without dangerouslySetInnerHTML', async () => {
    const rawSvg = '<svg viewBox="0 0 120 40" xmlns="http://www.w3.org/2000/svg"><circle cx="20" cy="20" r="10"/></svg>'
    const promoted = promoteStandaloneSvgBlocks(`Here is a chart:\n\n${rawSvg}\n\nAnd inline \`<svg><rect/></svg>\`.`)
    expect(promoted).toContain('```svg')
    expect(promoted).toContain('`<svg><rect/></svg>`')

    // Standalone SVG & <?xml fenced SVG both fingerprint cleanly
    const fps = extractMarkdownInlineFingerprints(
      `Intro\n\n${rawSvg}\n\n\`\`\`xml\n<?xml version="1.0"?>\n<svg viewBox="0 0 10 10"><rect width="5" height="5"/></svg>\n\`\`\``,
    )
    expect(fps.size).toBe(2)

    // Streaming mode MUST NOT promote standalone SVG
    const streamEl = await mountNode(
      <MarkdownBody allowInlineArtifactCard streaming>
        {rawSvg}
      </MarkdownBody>,
    )
    expect(streamEl.querySelector('[data-slot="inline-artifact-card"]')).toBeNull()

    // Non-streaming assistant message promotes standalone SVG into sandboxed InlineArtifactPreviewCard kind="svg"
    await unmountNode()
    const cardEl = await mountNode(
      <MarkdownBody allowInlineArtifactCard inlineArtifactPrefix="v42-svg">
        {`Look:\n\n${rawSvg}`}
      </MarkdownBody>,
    )
    const card = cardEl.querySelector('[data-slot="inline-artifact-card"]')
    expect(card).not.toBeNull()
    expect(card!.getAttribute('data-inline-artifact-kind')).toBe('svg')
  })

  it('9. V42-P1-9 + X-Hexagon-Locale: Hiring non-QA extraction & submitting lock, Skills scope selector, optimistic running approval, narrow responsive Diff/Header, and X-Hexagon-Locale on Tauri invoke', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!

    // 9a. Passive hiring suggestion extracts user's named role (no fabricated QA fallback)
    const detected = detectPassiveHiringSuggestion([
      {
        seq: 1,
        session_id: sid,
        timestamp_ms: Date.now(),
        kind: {
          kind: 'user_message',
          text: '我们团队缺一个露珠讲解员，负责播报清晨露珠与植物观察。',
          attachments: [],
          mentions: [],
        },
      },
    ])
    expect(detected).not.toBeNull()
    expect(detected!.customTitle).toBe('露珠讲解员')
    expect(detected!.roleTitleKey).toBe('hiring.suggestCustomTitle')
    expect(detected!.suggestedSkills).toEqual([])
    const suggEl = await mountNode(
      <HiringSuggestionCard suggestion={detected!} onStartInterview={() => {}} onDismiss={() => {}} />,
    )
    expect(suggEl.querySelector('[data-hiring-suggestion-title]')?.textContent).toBe('露珠讲解员')
    expect(suggEl.textContent).not.toContain('QA')

    // 9b. CandidateInterviewStage disables Offer & Swap buttons while submitting and shows role="status"
    await unmountNode()
    const onOpenOfferSpy = vi.fn()
    const stageEl = await mountNode(
      <CandidateInterviewStage
        session={{
          hiring_id: 'hire-v42',
          state: 'interviewing',
          role_intent: 'Narrator',
          prestudy_status: { kind: 'skipped_no_workspace' },
          swap_count: 1,
          max_swaps: 8,
          current_candidate: {
            candidate_id: 'cand-1',
            ordinal: 1,
            display_name: 'Dew Narrator',
            color_token: 'teal',
            work_soul_summary: 'Morning nature narrator',
            work_soul_markdown: '# Dew Narrator\nMorning nature narrator.',
            recommended_skills: [],
            recommended_mcp_servers: [],
          },
          interview_turns: [],
          peer_reviews: [],
          created_at_ms: Date.now(),
          updated_at_ms: Date.now(),
          expires_at_ms: Date.now() + 60_000,
        }}
        effectivePersona={{ enabled: false, calm_mode: false, style_markdown: '', voice_profile: null, persona_rev: 0 }}
        onInterviewPersonaChange={() => {}}
        streamingText=""
        submitting
        hasEligibleVeterans={false}
        composerDraft=""
        onComposerDraftChange={() => {}}
        onSendTurn={() => {}}
        onSwapCandidate={() => {}}
        onOpenPeerReview={() => {}}
        onOpenOffer={onOpenOfferSpy}
        onRequestExit={() => {}}
      />,
    )
    const offerBtn = stageEl.querySelector<HTMLButtonElement>('[data-hiring-offer-btn]')!
    const swapBtn = stageEl.querySelector<HTMLButtonElement>('[data-hiring-swap-btn]')!
    expect(offerBtn.getAttribute('aria-disabled')).toBe('true')
    expect(swapBtn.getAttribute('aria-disabled')).toBe('true')
    expect(swapBtn.getAttribute('aria-busy')).toBe('true')
    await act(async () => {
      offerBtn.click()
    })
    expect(onOpenOfferSpy).not.toHaveBeenCalled()
    expect(stageEl.querySelector('[data-hiring-submitting-status]')?.getAttribute('role')).toBe('status')

    // 9c. ConnectorsMcpSkillsTab renders StyledSelect data-skill-scope-select with Global + boundWorkspaces
    await unmountNode()
    const skillsEl = await mountNode(<ConnectorsMcpSkillsTab mode="skills" />)
    await flushMicrotasks()
    await act(async () => {
      skillsEl.querySelector<HTMLButtonElement>('[data-skills-open-create-btn]')!.click()
    })
    const scopeTrigger = skillsEl.querySelector<HTMLButtonElement>('[data-skill-scope-select]')
    expect(scopeTrigger).not.toBeNull()
    expect(scopeTrigger!.tagName).not.toBe('SELECT')

    // 9d. projectsNeedsYouSlice optimistic approval status is 'running' (zero Completed->Failed->Completed flicker)
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-v42-opt',
        bot_id: bot.bot_id,
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-5.3-codex',
        seq: 50,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sid,
        turn_id: 'turn-v42-opt',
        bot_id: bot.bot_id,
        attempt_epoch: 1,
        seq: 51,
        receipt: {
          call_id: 'call-v42-appr',
          tool_name: 'shell',
          tier: 'write_or_command_card',
          status: 'running',
          summary: 'Run check',
          payload: {
            kind: 'approval',
            approval_id: 'appr-v42-1',
            tool_name: 'shell',
            target: 'echo ok',
            tier: 'l2',
            requires_host_approval_receipt: false,
            resolution: null,
          },
        },
      })
    })
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'resolve_tool_approval') {
        return Promise.resolve({
          op: 'tool_approval_resolved',
          session_id: sid,
          approval_id: 'appr-v42-1',
          resolution: req.resolution,
          resolved_at_ms: Date.now(),
        })
      }
      return origCmd(req)
    })
    await act(async () => {
      await useAppStore.getState().resolveToolApproval({
        sessionId: sid,
        approvalId: 'appr-v42-1',
        resolution: 'approved_once',
        requiresHostReceipt: false,
      })
    })
    const receipt = useAppStore.getState().liveTurns[sid]?.tool_receipts.find((r) => r.call_id === 'call-v42-appr')
    expect(receipt?.status).toBe('running')

    // 9e. IdeDiffSurface & ChatHeader narrow responsive classes
    await unmountNode()
    const diffEntry: DiffFileEntry = {
      relative_path: 'src/index.ts',
      binary: false,
      added_lines: 1,
      removed_lines: 0,
      hunks: [
        {
          hunk_id: 'h-v42',
          header: '@@ -1,1 +1,2 @@',
          lines: [
            { kind: 'context', text: 'const x = 1', old_line: 1, new_line: 1 },
            { kind: 'added', text: 'const y = 2', old_line: null, new_line: 2 },
          ],
        },
      ],
    }
    const diffEl = await mountNode(
      <IdeDiffSurface
        relPath="src/index.ts"
        modifiedContent={'const x = 1\nconst y = 2'}
        gitDiffEntry={diffEntry}
        checkpointDiffEntry={null}
        onAskAiReview={() => {}}
        onClose={() => {}}
      />,
    )
    expect(diffEl.querySelector('[data-slot="ide-diff-surface"]')?.className).toContain('@container')
    expect(diffEl.querySelector('[data-slot="ide-diff-toolbar"]')?.className).toContain('flex-wrap')
    expect(diffEl.querySelector('[data-ide-diff-ask-ai]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(diffEl.querySelector('[data-ide-diff-ask-ai] .hx-expand-track')).not.toBeNull()
    expect(diffEl.querySelector('[data-ide-diff-layout-btn="inline"]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(diffEl.querySelector('[data-ide-diff-layout-btn="inline"] .hx-expand-track')).not.toBeNull()

    await unmountNode()
    const headerEl = await mountNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle="Narrow Pane Readable Title"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={{ kind: 'directory', scope_id: 'ws-1', dir_hash: demoSha256Hex('ws-1'), display_name: 'workspace-demo' }}
        trustedWorkspaces={[]}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    const titleClass = headerEl.querySelector('[data-chat-title-btn]')?.className ?? ''
    expect(titleClass).toContain('min-w-[88px]')
    expect(titleClass).toContain('@[360px]:min-w-[112px]')
    expect(headerEl.querySelector('[data-d61-cli-toggle-btn]')?.innerHTML).toContain('@2xl:inline')
    expect(headerEl.querySelector('[data-workspace-display-name]')?.className).toContain('@md:inline')

    // 9f. X-Hexagon-Locale propagates on Tauri invoke and updates dynamically after language switch (msg_b3d8b715b15e)
    const invokedHeaders: Array<Record<string, string> | undefined> = []
    const mockBridge: TauriBridge = {
      listen: async () => () => {},
      invoke: async <T,>(_cmd: string, _args?: Record<string, unknown>, options?: { headers?: Record<string, string> }) => {
        invokedHeaders.push(options?.headers)
        return {
          type: 'query_result',
          request_id: 'q1',
          result: {
            op: 'protocol_info',
            info: {
              protocol_version: 1,
              min_supported_version: 1,
              max_safe_js_integer: 9_007_199_254_740_991,
              daemon_instance_epoch: 1,
            },
            host: { kind: 'local_host' },
          },
        } as T
      },
    }
    const transport = new TauriTransport(mockBridge)
    await act(async () => {
      await setLang('en')
    })
    await transport.query({ op: 'protocol_info' })
    await act(async () => {
      await setLang('zh-CN')
    })
    await transport.query({ op: 'protocol_info' })
    await act(async () => {
      await setLang('ja')
    })
    await transport.query({ op: 'protocol_info' })

    expect(invokedHeaders.map((h) => h?.['X-Hexagon-Locale'])).toEqual(['en', 'zh-CN', 'ja'])
    await transport.dispose()
  })
})
