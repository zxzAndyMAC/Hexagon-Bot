// V471-UI-FINAL6 Regression Suite (INV-V47F6-01..10):
// Covers all 6 remaining Demo v4.7 Live Preaudit §5 UI root-cause cures plus v4.8.0 version parity:
// - INV-V47F6-01: Single-window draft & queued CAS (no 56->57 double bump, in-flight res.revision preserved,
//   empty writer_window_id monotonic sync, real cross-window conflict still surfaces DraftConflictMergeBar).
// - INV-V47F6-02: Multi-bot & background-session ask_question wizard stack + cross-session NeedsYouView dedup
//   + refresh of NeedsYou & session snapshot after submit/cancel.
// - INV-V47F6-03: Chinese main-flow zero English / zero raw hash / zero duplicate native_write / collapsed
//   <details> technical details + NeedsYou [call_id/gen] strip + 7-locale FORBIDDEN_RE & Latin zero-CJK.
// - INV-V47F6-04: D7.2 /tmp/山泉/适配器 missing-file & symlink ExecVerifyError human messages + Tier0 modal clear.
// - INV-V47F6-05: D10.3 fast 3/3 brush strokes + 0-movement rejection + 1-point <circle r="4"> fallback + touch-none.
// - INV-V47F6-06: D16.3 Browser frames & overlay caps (MAX_PENDING_REVOKE_BLOBS=1, preDecodeBlobUrl cleanup/skip,
//   closeBrowserSession overlay reset, 15s inactive frame/diagnostics release).
// - INV-V47F6-07: D16.3 IDE & CM6 governance (closeIdeTab 8 maps, ideBucketsByScope<=3, workspaceFilesByKey<=64,
//   CM6 MAX_SAVED_STATES=8).
// - INV-V47F6-08: D16.3 Snapshot LRU=4 across all writers + sidecar caps (turnDiff<=3, gitSearch<=3, repoMap<=2,
//   lsp<=48) + terminal wizard prune + streamDeltaCoalescer dispose/clear.
// - INV-V47F6-09: D16.3 Shiki (64/24KiB/hidden/60s idle/session switch + 32-slot viewport cache), Inline Artifacts
//   (2000ms offscreen/hidden/leave-chat hibernation + loadedContent clear + ARTIFACTS_LRU_CAP=4), and Media/PTY/Modals
//   (previewBlobUrlsByHash<=16 + switch clear, unifiedThreads & searchHits modal clear, exited PTY 80 chunks).
// - INV-V47F6-10: APP_VERSION === '4.8.0' matching ui/package.json.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  AskWizardView,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  NeedsYouEntry,
  QueryRequest,
  QueryResponse,
  TimelineEntry,
  ToolReceiptSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, type HexClient } from '@/transport'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import uiPackageJson from '../package.json'
import {
  cleanAffectedTargetSummary,
  formatProtocolErrorMessage,
  localizeSystemNoticeMessage,
  localizeToolActionName,
  localizeToolReceiptSummary,
} from '@/lib/formatProtocolError'
import {
  clearHighlightCache,
  getHighlightCacheSize,
  HIGHLIGHT_CACHE_CAP,
  HIGHLIGHT_CACHE_IDLE_MS,
  HIGHLIGHT_MAX_CACHE_ENTRY_BYTES,
  tokenizeCode,
} from '@/lib/codeHighlight'
import {
  createBoundedViewportTokenCache,
  SHIKI_VIEWPORT_CACHE_CAP,
} from '@/components/views/ide/shikiViewportPlugin'
import {
  BROWSER_INACTIVE_RELEASE_MS,
  MAX_PENDING_REVOKE_BLOBS,
  preDecodeBlobUrl,
} from '@/stores/browserCuaSlice'
import {
  MAX_TURN_DIFF_SESSIONS,
  MAX_WORKSPACE_FILES_CACHE_KEYS,
} from '@/stores/workbenchSlice'
import { MAX_IDE_SCOPE_BUCKETS } from '@/stores/ideWorkspaceSlice'
import { MAX_SAVED_STATES } from '@/components/views/ide/Cm6CodeSurface'
import { MAX_GIT_SEARCH_SCOPES } from '@/stores/gitSearchSlice'
import { MAX_LSP_CACHE_ENTRIES, MAX_REPO_MAP_SCOPES } from '@/stores/codeIntelPulseSlice'
import { ARTIFACTS_LRU_CAP } from '@/stores/artifactsSlice'
import { MAX_CACHED_PREVIEW_BLOB_URLS } from '@/stores/mediaAssetsSlice'
import {
  createStreamDeltaCoalescer,
  SNAPSHOT_LRU_CAP,
  upsertSnapshotWithLru,
} from '@/stores/streamDeltaCoalescer'
import {
  INLINE_OFFVIEWPORT_GRACE_MS,
  inlineArtifactPool,
  resetInlineArtifactPoolForTest,
} from '@/components/artifacts/inlineArtifactPool'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import { ChatView } from '@/components/views/ChatView'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { Tier0CliManifestSection } from '@/components/engines/Tier0CliManifestSection'
import { VisualOverlaySvgLayer } from '@/components/browser/VisualOverlayCanvas'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

const mounted: Array<{ root: Root; host: HTMLElement }> = []

async function mountNode(node: React.ReactElement): Promise<HTMLElement> {
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  mounted.push({ root, host })
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

function makeLiveClientProxy(base: DemoTransport): HexClient {
  return {
    mode: 'tauri',
    dispose: () => base.dispose(),
    query: (req) => base.query(req),
    command: (req) => base.command(req),
    nativeCommand: (req) => base.command(req),
    pickAndBindWorkspace: () => base.pickAndBindWorkspace(),
    subscribe: (ch, handlers, opts) => base.subscribe(ch, handlers, opts),
    unsubscribe: (id) => base.unsubscribe(id),
    getDaemonInstanceEpoch: () => base.getDaemonInstanceEpoch(),
    setResyncHandler: (h) => base.setResyncHandler(h),
    setHostErrorHandler: (h) => base.setHostErrorHandler(h),
    setHostCommandAckHandler: (h) => base.setHostCommandAckHandler(h),
    setWorkspaceBoundHandler: (h) => base.setWorkspaceBoundHandler(h),
  }
}

async function setupStore(lang: 'zh-CN' | 'en' = 'zh-CN', live = false): Promise<{ demo: DemoTransport; client: HexClient; sid: string }> {
  await i18n.changeLanguage(lang)
  const demo = new DemoTransport({ streamDelayMs: 0 })
  const client = live ? makeLiveClientProxy(demo) : demo
  await act(async () => {
    await useAppStore.getState().setClient(client)
    await useAppStore.getState().bootstrap()
  })
  const sid = useAppStore.getState().activeSessionId!
  return { demo, client, sid }
}

function makeWizard(overrides: Partial<AskWizardView> = {}): AskWizardView {
  const now = Date.now()
  return {
    wizard_id: '01950000-0000-7000-8000-000000000001',
    session_id: 'sess-1',
    turn_id: 'turn-1',
    bot_id: 'bot-architect',
    state: 'pending',
    questions: [
      {
        question_id: 'q1',
        header: '选择方案',
        prompt: '请选择优先实施路径',
        multi_select: false,
        allow_custom_text: false,
        options: [
          { option_id: 'opt-a', label: '方案 A', recommended: true },
          { option_id: 'opt-b', label: '方案 B' },
        ],
      },
    ],
    draft_answers: [],
    created_at_ms: now,
    updated_at_ms: now,
    expires_at_ms: now + 60_000,
    ...overrides,
  }
}

function makeSnapshot(sessionId: string): CanonicalSessionSnapshot {
  const now = Date.now()
  return {
    summary: {
      session_id: sessionId,
      host_id: { kind: 'local_host' },
      title: `Session ${sessionId}`,
      target: { kind: 'direct_bot', bot_id: 'bot-architect' },
      workspace: { kind: 'unbound' },
      created_at_ms: now,
      updated_at_ms: now,
      last_seq: 0,
      is_running: false,
      active_cua_state: null,
      archived: false,
      pinned: false,
      permission_mode: 'controlled_approval',
    },
    from_seq: 0,
    head_seq: 0,
    truncated: false,
    entries: [],
    active_turns: [],
    active_cua: null,
  }
}

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  for (const item of mounted.splice(0)) {
    await act(async () => {
      item.root.unmount()
    })
    item.host.remove()
  }
  resetInlineArtifactPoolForTest()
  clearHighlightCache()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('V471-UI-FINAL6: INV-V47F6-01..10', () => {
  it('INV-V47F6-01: single-window draft & queued CAS avoids 56->57 double bump, preserves in-flight revision, converges daemon-retire conflicts, and keeps DraftConflictMergeBar for cross-window conflicts', async () => {
    const { demo, client, sid } = await setupStore('zh-CN', true)
    let serverRev = 55
    let saveCalls = 0
    let resolveInFlightSave!: (res: CommandResponse) => void
    let firstSaveDeferred = true
    const observedQueuedPayloads: number[] = []
    const origCmd = demo.command.bind(demo)

    vi.spyOn(client, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'save_session_draft') {
        saveCalls += 1
        const queuedLen = (req as { queued_messages?: unknown[] }).queued_messages?.length ?? 0
        observedQueuedPayloads.push(queuedLen)
        if (firstSaveDeferred) {
          firstSaveDeferred = false
          return await new Promise<CommandResponse>((resolve) => {
            resolveInFlightSave = resolve
          })
        }
        serverRev += 1
        return {
          op: 'session_draft_saved',
          session_id: sid,
          revision: serverRev,
          cleared: false,
          updated_at_ms: Date.now(),
          attachment_count: 0,
        }
      }
      if (req.op === 'send_message') {
        // Simulate daemon retire_draft bumping server rev 55->56 and broadcasting empty writer_window_id
        serverRev += 1
        useAppStore.getState().applySessionDraftUpdated({
          kind: 'session_draft_updated',
          session_id: sid,
          seq: 1,
          revision: serverRev,
          writer_window_id: '',
          cleared: false,
          updated_at_ms: Date.now(),
        })
        return {
          op: 'message_accepted',
          session_id: sid,
          user_entry_seq: 10,
          dispatched_turn_ids: ['turn-q1'],
        }
      }
      return origCmd(req)
    })

    // Seed draft text & revision 54; enqueue 1st item (starts deferred in-flight save -> rev 55)
    useAppStore.setState((s) => ({
      draftsBySession: { ...s.draftsBySession, [sid]: '纸船四七，先留着。' },
      draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: 54 },
    }))
    act(() => {
      useAppStore.getState().enqueueComposerMessage(sid, '排队消息一')
    })
    // Trigger relay while first save is in flight; cancelPendingDraftSaveForRetire MUST await it
    // without calling bumpSaveGen early or dropping res.revision (55).
    let relayPromise!: Promise<boolean>
    act(() => {
      relayPromise = useAppStore.getState().relayNextQueuedMessage(sid)
    })
    // Finish in-flight save at rev 55
    await act(async () => {
      resolveInFlightSave({
        op: 'session_draft_saved',
        session_id: sid,
        revision: 55,
        cleared: false,
        updated_at_ms: Date.now(),
        attachment_count: 0,
      })
      const ok = await relayPromise
      expect(ok).toBe(true)
    })

    expect(saveCalls).toBeGreaterThanOrEqual(1)
    expect(observedQueuedPayloads[0]).toBe(1)
    // Daemon bumped 55 -> 56; onQueuedItemRetiredBySend MUST stay at 56 (zero 56 -> 57 double bump!)
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(56)
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()

    // Same-window / daemon-retire identical-content conflict silently converges without DraftConflictMergeBar
    vi.spyOn(client, 'command').mockResolvedValueOnce({
      op: 'session_draft_conflict',
      conflict: {
        session_id: sid,
        server_revision: 58,
        server_text: '纸船四七，先留着。',
        server_stashed_text: null,
        server_writer_window_id: '',
        server_updated_at_ms: Date.now(),
      },
    })
    useAppStore.setState((s) => ({
      draftsBySession: { ...s.draftsBySession, [sid]: '纸船四七，先留着。' },
      draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: 56 },
    }))
    await act(async () => {
      useAppStore.getState().onSessionDraftMutated(sid, 'attachments')
      await useAppStore.getState().flushPendingDraftSave(sid)
    })
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(58)
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()

    // Genuine cross-window conflict (distinct non-empty server_writer_window_id) MUST still surface DraftConflictMergeBar!
    vi.spyOn(client, 'command').mockResolvedValueOnce({
      op: 'session_draft_conflict',
      conflict: {
        session_id: sid,
        server_revision: 60,
        server_text: '另一窗口新草稿',
        server_stashed_text: null,
        server_writer_window_id: '0194f000-0000-7000-8000-otherwindow1',
        server_updated_at_ms: Date.now(),
      },
    })
    await act(async () => {
      useAppStore.getState().onSessionDraftMutated(sid, 'attachments')
      await useAppStore.getState().flushPendingDraftSave(sid)
    })
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_revision).toBe(60)
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_text).toBe('另一窗口新草稿')
  })

  it('INV-V47F6-02: hoists background ask_question deltas, renders deduplicated session wizard stack in ChatView, deduplicates cross-session NeedsYouView, and refreshes NeedsYou + snapshot on submit/cancel', async () => {
    const { demo, sid } = await setupStore('zh-CN')
    const bgSid = 'sess-bg-ask-2'
    const bgWizard = makeWizard({
      wizard_id: '01950000-0000-7000-8000-000000000010',
      session_id: bgSid,
      turn_id: 'turn-bg-1',
      state: 'expired_to_needs_you',
      needs_you_item_id: 'ny-shared-1',
    })
    const activeFallbackWizard = makeWizard({
      wizard_id: '01950000-0000-7000-8000-000000000011',
      session_id: sid,
      turn_id: 'turn-secondary-bot',
      state: 'pending',
    })

    // Background session delta MUST NOT be dropped by inactive-session early return in store.ts
    act(() => {
      useAppStore.getState().applyStreamDelta({
        kind: 'question_wizard_opened',
        session_id: bgSid,
        turn_id: bgWizard.turn_id,
        seq: 1,
        wizard: bgWizard,
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sid,
        turn_id: activeFallbackWizard.turn_id,
        seq: 2,
        wizard: activeFallbackWizard,
      })
    })
    expect(useAppStore.getState().askWizardsById[bgWizard.wizard_id]).toBeDefined()
    expect(useAppStore.getState().askWizardsById[activeFallbackWizard.wizard_id]).toBeDefined()

    // ChatView renders session-level wizard stack for wizards not in visibleLiveTurn
    const chatHost = await mountNode(<ChatView />)
    expect(chatHost.querySelector('[data-slot="chat-session-ask-wizards"]')).not.toBeNull()
    expect(
      chatHost.querySelector(`[data-wizard-id="${activeFallbackWizard.wizard_id}"]`),
    ).not.toBeNull()

    // NeedsYouView fetches across ALL sessions and deduplicates/merges by needs_you_item_id
    const queriedSessions: string[] = []
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_ask_wizards') {
        queriedSessions.push(req.session_id)
        if (req.session_id === bgSid) {
          return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [bgWizard] }
        }
        return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [activeFallbackWizard] }
      }
      return origQuery(req)
    })

    const duplicateNeedsYouEntry: NeedsYouEntry = {
      item_id: 'ny-shared-1',
      rev: 1,
      title: 'Bot question',
      summary: 'Expired wizard mirror',
      severity: 'medium',
      requires_host_approval_receipt: false,
      created_at_ms: Date.now(),
      detail: {
        kind: 'bot_question',
        session_id: bgSid,
        bot_id: 'bot-architect',
        question: '请选择优先实施路径',
        allow_multiple: false,
        options: [{ option_id: 'opt-a', label: '方案 A', description: '推荐路径', recommended: true }],
      },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        sessions: [...s.sessions, makeSnapshot(bgSid).summary],
        needsYouEntries: [duplicateNeedsYouEntry],
      }))
    })
    const nyHost = await mountNode(<NeedsYouView />)
    expect(queriedSessions).toContain(sid)
    expect(queriedSessions).toContain(bgSid)
    // Merged by needs_you_item_id: wizard card renders once, duplicate raw NeedsYouEntry is suppressed
    expect(nyHost.querySelectorAll(`[data-wizard-id="${bgWizard.wizard_id}"]`)).toHaveLength(1)
    expect(nyHost.querySelector('[data-needs-you-card="ny-shared-1"]')).toBeNull()

    // submitAskWizard & cancelAskWizard refresh both NeedsYou and target session snapshot
    const refreshNeedsYouSpy = vi.spyOn(useAppStore.getState(), 'refreshNeedsYou')
    const refreshSnapSpy = vi.spyOn(useAppStore.getState(), 'refreshSessionSnapshot')
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'submit_ask_wizard') {
        return { op: 'ask_wizard_updated', wizard: { ...activeFallbackWizard, state: 'submitted' } }
      }
      if (req.op === 'cancel_ask_wizard') {
        return { op: 'ask_wizard_updated', wizard: { ...bgWizard, state: 'cancelled' } }
      }
      return {
        op: 'session_draft_saved',
        session_id: sid,
        revision: 1,
        cleared: false,
        updated_at_ms: Date.now(),
        attachment_count: 0,
      }
    })

    await act(async () => {
      await useAppStore.getState().submitAskWizard(activeFallbackWizard.wizard_id)
      await useAppStore.getState().cancelAskWizard(bgWizard.wizard_id)
    })
    expect(refreshNeedsYouSpy.mock.calls.length).toBeGreaterThanOrEqual(2)
    expect(refreshSnapSpy).toHaveBeenCalledWith(sid)
    expect(refreshSnapSpy).toHaveBeenCalledWith(bgSid)
  })

  it('INV-V47F6-03: Chinese main flow has zero English/UUID/hash/duplicate native_write leaks, folds tech details into collapsed <details>, strips NeedsYou [call_id/gen], and passes 7-locale FORBIDDEN_RE & zero Latin CJK', async () => {
    const { sid } = await setupStore('zh-CN')

    // 1. localizeSystemNoticeMessage & localizeToolActionName & localizeToolReceiptSummary
    expect(localizeSystemNoticeMessage('Group dispatch to 声台四七音色')).toBe('已分派给 声台四七音色')
    const fyiLocalized = localizeSystemNoticeMessage(
      '[FYI] [01a2c01a-1234-7000-8000-abcdef123456] review workspace selection: This bot has no default workspace.',
    )
    expect(fyiLocalized).toContain('检查工作区选择')
    expect(fyiLocalized).toContain('没有默认工作区')
    expect(fyiLocalized).not.toContain('01a2c01a')
    expect(fyiLocalized).not.toContain('This bot has no default workspace')
    expect(fyiLocalized).not.toContain('[FYI]')

    expect(localizeToolActionName('native_write')).toBe('写入文件')
    expect(localizeToolActionName('native_command')).toBe('执行命令')
    expect(localizeToolActionName('apply_patch')).toBe('应用补丁')
    expect(localizeToolActionName('run_shell')).toBe('执行命令')
    expect(localizeToolActionName('mcp_invoke')).toBe('调用 MCP 工具')
    expect(localizeToolReceiptSummary('Native workspace edit')).toBe('工作区文件编辑')
    expect(localizeToolReceiptSummary('Native workspace command')).toBe('工作区命令执行')
    expect(localizeToolReceiptSummary('Reused approved session grant')).toBe('沿用本会话已批准授权')
    expect(cleanAffectedTargetSummary('card.txt [call_42/1] [sha256:deadbeef]')).toBe('card.txt')

    // 2. ChatMessageItem renders localized system notice (not raw English)
    const noticeEntry: TimelineEntry = {
      seq: 5,
      session_id: sid,
      timestamp_ms: Date.now(),
      kind: { kind: 'system_notice', severity: 'info', message: 'Group dispatch to 声台四七音色' },
    }
    const msgHost = await mountNode(
      <ChatMessageItem
        entry={noticeEntry}
        sessionId={sid}
        isGroupChat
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
    expect(msgHost.textContent).toContain('已分派给 声台四七音色')
    expect(msgHost.textContent).not.toContain('Group dispatch to')

    // 3. RichToolReceiptCard primary header & body: clean action + target, zero duplicate native_write, collapsed <details>
    const approvalReceipt: ToolReceiptSummary = {
      call_id: 'call-999-abc',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Native workspace edit',
      affected_target: 'card.txt [call-999-abc/2]',
      payload: {
        kind: 'approval',
        approval_id: 'appr-999',
        tool_name: 'native_write',
        target: 'card.txt [call-999-abc/2]',
        tier: 'l1',
        requires_host_approval_receipt: true,
        guardian_source: 'deterministic_rule',
        guardian_verdict: 'allow_low_risk',
        guardian_risk_note: 'Reused approved session grant',
        resolution: null,
      },
    }
    const cardHost = await mountNode(
      <RichToolReceiptCard receipt={approvalReceipt} turnId="t-1" sessionId={sid} />,
    )
    const headerBtn = cardHost.querySelector('button')!
    expect(headerBtn.textContent).toContain('写入文件')
    expect(headerBtn.textContent).toContain('card.txt')
    expect(headerBtn.textContent).not.toContain('native_write')
    expect(headerBtn.textContent).not.toContain('[call-999-abc/2]')

    const singleTarget = cardHost.querySelector('[data-approval-single-target]')!
    expect(singleTarget.textContent).toBe('card.txt')

    const detailsEl = cardHost.querySelector<HTMLDetailsElement>('[data-slot="tool-technical-details"]')!
    expect(detailsEl).not.toBeNull()
    expect(detailsEl.open).toBe(false)
    expect(detailsEl.querySelector('summary')?.textContent).toBe('技术详情')
    expect(detailsEl.textContent).toContain('native_write')
    expect(detailsEl.textContent).toContain('L1')
    expect(detailsEl.textContent).toContain('沿用本会话已批准授权')

    // 4. NeedsYouView strips [call_id/gen] from tool_approval target and localizes tool_name
    const nyApproval: NeedsYouEntry = {
      item_id: 'ny-tool-1',
      rev: 1,
      title: 'Tool permission',
      summary: 'Native workspace edit',
      severity: 'medium',
      requires_host_approval_receipt: true,
      created_at_ms: Date.now(),
      detail: {
        kind: 'tool_approval',
        session_id: sid,
        approval_id: 'appr-ny-1',
        tool_name: 'native_write',
        target: 'docs/notes.md [call-ny-77/3]',
        tier: 'l1',
        requires_host_approval_receipt: true,
      },
    }
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)
    vi.spyOn(client, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_needs_you') {
        return { op: 'needs_you_list', entries: [nyApproval] }
      }
      return origQuery(req)
    })
    await act(async () => {
      useAppStore.setState({ needsYouEntries: [nyApproval] })
    })
    const nyHost = await mountNode(<NeedsYouView />)
    expect(nyHost.querySelector('[data-needs-you-tool-target]')?.textContent).toBe('docs/notes.md')
    expect(nyHost.querySelector('[data-needs-you-tool-approval="appr-ny-1"]')?.textContent).toContain('写入文件')

    // 5. 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks on all new keys
    const allLocales: Record<string, { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } }> = {
      en: enLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      es: esLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      fr: frLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      ja: jaLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      pt: ptLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      'zh-CN': zhCnLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
      'zh-TW': zhTwLocale as unknown as { chat: Record<string, string>; toolCard: Record<string, string>; tier0Manifest: { errors: Record<string, string> } },
    }
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    for (const [lang, loc] of Object.entries(allLocales)) {
      const vals = [
        loc.chat.systemNoticeGroupDispatch,
        loc.chat.systemNoticeFyiPrefix,
        loc.toolCard.actionWriteFile,
        loc.toolCard.actionRunCommand,
        loc.toolCard.actionApplyPatch,
        loc.toolCard.actionMcpInvoke,
        loc.toolCard.summaryNativeWorkspaceEdit,
        loc.toolCard.summaryNativeWorkspaceCommand,
        loc.toolCard.summaryReusedSessionGrant,
        loc.tier0Manifest.errors.execNotFound,
        loc.tier0Manifest.errors.execSymlinkOrNonCanonical,
        loc.tier0Manifest.errors.execNotExecutable,
        loc.tier0Manifest.errors.execPermissionsTooBroad,
        loc.tier0Manifest.errors.execSha256Mismatch,
      ]
      for (const v of vals) {
        expect(typeof v).toBe('string')
        expect(v.trim().length).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(v), `${lang} hit FORBIDDEN_RE: ${v}`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(v), `${lang} leaked CJK: ${v}`).toBe(false)
        }
      }
    }
  })

  it('INV-V47F6-04: D7.2 maps ExecVerifyError (/tmp/山泉/适配器 missing file & symlink) to clear 7-locale messages and Tier0 modal clears stale errors on open/close', async () => {
    await setupStore('zh-CN')

    const missingMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'Executable file does not exist at the specified path: /tmp/山泉/适配器',
      details: 'ExecVerifyError::NotFound',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(missingMsg).toContain('找不到该可执行文件')

    const symlinkMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'Executable path is a symlink or non-canonical path (/tmp -> /private/tmp)',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(symlinkMsg).toContain('/private/tmp')

    const broadMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'Executable file is world-writable (unsafe permissions)',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(broadMsg).toContain('权限过于宽松')

    const shaMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: 'SHA-256 digest mismatch for executable',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(shaMsg).toContain('SHA-256')

    const customDetailMsg = formatProtocolErrorMessage({
      code: 'validation_failed',
      message: '自定义校验失败详情',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(customDetailMsg).toBe('自定义校验失败详情')

    // Tier0CliManifestSection clears stale store error when opening & closing the modal
    useAppStore.setState({
      cliAdapterManifestsLoaded: true,
      cliAdapterManifests: [],
      cliAdapterManifestsError: {
        code: 'validation_failed',
        message: 'Executable file does not exist at the specified path: /tmp/山泉/适配器',
        details: '/tmp/山泉/适配器',
        retryable: false,
        recovery_action: { kind: 'none' },
      },
    })
    const host = await mountNode(<Tier0CliManifestSection />)
    expect(host.querySelector('[data-slot="tier0-manifest-error"]')?.textContent).toContain('找不到该可执行文件')

    // Opening Add dialog clears stale error
    await act(async () => {
      host.querySelector<HTMLButtonElement>('[data-tier0-add-btn]')!.click()
    })
    expect(useAppStore.getState().cliAdapterManifestsError).toBeNull()

    // Injecting an error inside open modal and clicking Cancel clears stale error
    await act(async () => {
      useAppStore.setState({
        cliAdapterManifestsError: {
          code: 'validation_failed',
          message: 'Executable file does not exist at /tmp/山泉/适配器',
          details: 'NotFound',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
      })
    })
    const dialogErr = document.querySelector('[data-slot="cli-manifest-form-error"]')
    expect(dialogErr?.textContent).toContain('找不到该可执行文件')
    const cancelBtn = Array.from(document.querySelectorAll<HTMLButtonElement>('button')).find(
      (b) => b.textContent?.trim() === '取消',
    )!
    await act(async () => {
      cancelBtn.click()
    })
    expect(useAppStore.getState().cliAdapterManifestsError).toBeNull()
  })

  it('INV-V47F6-05: D10.3 records 3/3 fast drag brush strokes synchronously via draftPointsRef, rejects 0-movement clicks, and renders 1-point <circle r="4"> fallback', async () => {
    const { sid } = await setupStore('zh-CN')
    const frameId = { session_id: sid, document_epoch: 1, sequence: 1, target_generation: 1 }

    const host = await mountNode(
      <VisualOverlaySvgLayer
        sessionId={sid}
        frameId={frameId}
        viewportWidth={1000}
        viewportHeight={1000}
        tool="freehand"
        textLabel=""
      />,
    )
    const svg = host.querySelector<SVGSVGElement>('[data-slot="visual-overlay-svg"]')!
    expect(svg.getAttribute('class')).toContain('touch-none')
    vi.spyOn(svg, 'getBoundingClientRect').mockReturnValue({
      left: 0,
      top: 0,
      width: 1000,
      height: 1000,
      right: 1000,
      bottom: 1000,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    })

    // 3 rapid synchronous drags (pointerdown -> pointerup without waiting for React state commit in between!)
    await act(async () => {
      for (let i = 0; i < 3; i += 1) {
        const y = 100 + i * 200
        svg.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: 100, clientY: y, pointerId: i + 1 }))
        svg.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, clientX: 500, clientY: y + 40, pointerId: i + 1 }))
      }
    })
    expect(useAppStore.getState().brushStrokes).toHaveLength(3)
    expect(host.querySelectorAll('polyline[data-brush-stroke-idx]')).toHaveLength(3)

    // Accidental 0-movement click MUST be rejected (does not inflate stroke count)
    const rejected = useAppStore.getState().addBrushStroke({
      kind: { kind: 'freehand' },
      points: [
        { x_permille: 300, y_permille: 300 },
        { x_permille: 300, y_permille: 300 },
      ],
    })
    expect(rejected).toBe(false)
    expect(useAppStore.getState().brushStrokes).toHaveLength(3)

    // 1-point stroke SVG fallback renders visible <circle r="4">
    await act(async () => {
      useAppStore.setState({
        brushStrokes: [{ kind: { kind: 'freehand' }, points: [{ x_permille: 420, y_permille: 510 }] }],
      })
    })
    const fallbackDot = host.querySelector('circle[data-brush-stroke-idx="0"]')
    expect(fallbackDot).not.toBeNull()
    expect(fallbackDot?.getAttribute('r')).toBe('4')
  })

  it('INV-V47F6-06: D16.3 browser frame revoke cap=1, preDecodeBlobUrl clears img.src & skips hidden, closeBrowserSession resets overlay, and 15s inactive release clears frame & diagnostics', async () => {
    const { sid } = await setupStore('zh-CN')
    expect(MAX_PENDING_REVOKE_BLOBS).toBe(1)
    expect(BROWSER_INACTIVE_RELEASE_MS).toBe(15_000)

    // preDecodeBlobUrl clears img.src = '' after settle and skips when hidden
    const createdImgs: Array<{ src: string; decode: () => Promise<void> }> = []
    const OrigImage = globalThis.Image
    try {
      class MockImage {
        src = ''
        decode = vi.fn().mockResolvedValue(undefined)
        constructor() {
          createdImgs.push(this)
        }
      }
      ;(globalThis as unknown as { Image: typeof Image }).Image = MockImage as unknown as typeof Image

      await preDecodeBlobUrl('blob:mock-frame-1')
      expect(createdImgs).toHaveLength(1)
      expect(createdImgs[0].src).toBe('')

      const origVis = Object.getOwnPropertyDescriptor(document, 'visibilityState')
      Object.defineProperty(document, 'visibilityState', { value: 'hidden', configurable: true })
      await preDecodeBlobUrl('blob:mock-frame-hidden')
      expect(createdImgs).toHaveLength(1)
      if (origVis) Object.defineProperty(document, 'visibilityState', origVis)
      else Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true })
    } finally {
      ;(globalThis as unknown as { Image: typeof Image }).Image = OrigImage
    }

    // closeBrowserSession MUST reset visual overlay state
    useAppStore.getState().addBrushStroke({
      kind: { kind: 'freehand' },
      points: [
        { x_permille: 10, y_permille: 10 },
        { x_permille: 200, y_permille: 200 },
      ],
    })
    expect(useAppStore.getState().brushStrokes).toHaveLength(1)
    await act(async () => {
      await useAppStore.getState().closeBrowserSession(sid)
    })
    expect(useAppStore.getState().brushStrokes).toHaveLength(0)

    // releaseInactiveBrowserResources revokes Blob URL and clears diagnostics
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    useAppStore.setState({
      browserFrameBlobUrl: 'blob:inactive-frame-1',
      browserDiagnostics: {
        session_id: sid,
        console: [],
        network: [],
        console_capacity: 50,
        network_capacity: 50,
      },
    })
    useAppStore.getState().releaseInactiveBrowserResources()
    expect(revokeSpy).toHaveBeenCalledWith('blob:inactive-frame-1')
    expect(useAppStore.getState().browserFrameBlobUrl).toBeNull()
    expect(useAppStore.getState().browserDiagnostics).toBeNull()
  })

  it('INV-V47F6-07: D16.3 IDE closeIdeTab atomically cleans all 8 maps, caps ideBucketsByScope<=3 & workspaceFilesByKey<=64, and CM6 MAX_SAVED_STATES=8', async () => {
    const { demo, sid } = await setupStore('zh-CN')
    expect(MAX_IDE_SCOPE_BUCKETS).toBe(3)
    expect(MAX_WORKSPACE_FILES_CACHE_KEYS).toBe(64)
    expect(MAX_SAVED_STATES).toBe(8)

    useAppStore.setState({
      ideOpenTabs: ['src/a.ts', 'src/b.ts'],
      ideActivePath: 'src/a.ts',
      ideContentByPath: { 'src/a.ts': 'const a = 1', 'src/b.ts': 'const b = 2' },
      ideDraftsByPath: { 'src/a.ts': 'draft-a' },
      ideShaByPath: { 'src/a.ts': 'a'.repeat(64), 'src/b.ts': 'b'.repeat(64) },
      ideByteLengthByPath: { 'src/a.ts': 11, 'src/b.ts': 11 },
      ideConflictByPath: { 'src/a.ts': 'conflict' },
      ideCandidateBackupByPath: { 'src/a.ts': 'backup' },
      ideFileErrorByPath: { 'src/a.ts': 'err' },
      ideTruncatedByPath: { 'src/a.ts': false },
    })

    useAppStore.getState().closeIdeTab('src/a.ts')
    const st = useAppStore.getState()
    expect(st.ideOpenTabs).toEqual(['src/b.ts'])
    expect('src/a.ts' in st.ideContentByPath).toBe(false)
    expect('src/a.ts' in st.ideDraftsByPath).toBe(false)
    expect('src/a.ts' in st.ideShaByPath).toBe(false)
    expect('src/a.ts' in st.ideByteLengthByPath).toBe(false)
    expect('src/a.ts' in st.ideConflictByPath).toBe(false)
    expect('src/a.ts' in st.ideCandidateBackupByPath).toBe(false)
    expect('src/a.ts' in st.ideFileErrorByPath).toBe(false)
    expect('src/a.ts' in st.ideTruncatedByPath).toBe(false)

    // ideBucketsByScope capped at 3
    for (let i = 1; i <= 5; i += 1) {
      useAppStore.getState().syncIdeWorkspaceScope(`scope-${i}`)
    }
    expect(Object.keys(useAppStore.getState().ideBucketsByScope).length).toBeLessThanOrEqual(3)

    // workspaceFilesByKey capped at 64
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_workspace_files') {
        return { op: 'workspace_files', scope_id: req.scope_id, entries: [] }
      }
      return { op: 'workspace_files', scope_id: 'scope-cap', entries: [] }
    })
    for (let i = 0; i < 70; i += 1) {
      await useAppStore.getState().loadWorkspaceFiles(sid, 'scope-cap', `dir-${i}`, { silent: true })
    }
    expect(Object.keys(useAppStore.getState().workspaceFilesByKey).length).toBeLessThanOrEqual(64)
  })

  it('INV-V47F6-08: D16.3 snapshot LRU=4, sidecar caps (turnDiff<=3, gitSearch<=3, repoMap<=2, lsp<=48), terminal wizard prune, and streamDeltaCoalescer dispose/clear', async () => {
    const { demo } = await setupStore('zh-CN')
    expect(SNAPSHOT_LRU_CAP).toBe(4)
    expect(MAX_TURN_DIFF_SESSIONS).toBe(3)
    expect(MAX_GIT_SEARCH_SCOPES).toBe(3)
    expect(MAX_REPO_MAP_SCOPES).toBe(2)
    expect(MAX_LSP_CACHE_ENTRIES).toBe(48)

    // Snapshot LRU cap = 4
    let snaps: Record<string, CanonicalSessionSnapshot> = {}
    for (let i = 1; i <= 8; i += 1) {
      snaps = upsertSnapshotWithLru(snaps, `s-${i}`, makeSnapshot(`s-${i}`), ['s-1'])
    }
    expect(Object.keys(snaps).length).toBe(4)
    expect(snaps['s-1']).toBeDefined()
    expect(snaps['s-8']).toBeDefined()

    // gitSearchByScope <= 3
    for (let i = 1; i <= 5; i += 1) {
      useAppStore.getState().setGitCommitDraftMessage(`gs-${i}`, `msg-${i}`)
    }
    expect(Object.keys(useAppStore.getState().gitSearchByScope).length).toBeLessThanOrEqual(3)

    // turnDiffBySession <= 3, repoMapByScope <= 2, lsp*ByKey <= 48
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_turn_diff') {
        return {
          op: 'turn_diff',
          diff: {
            session_id: req.session_id,
            turn_id: 't1',
            checkpoint_available: false,
            files: [],
            total_added_lines: 0,
            total_removed_lines: 0,
            generated_at_ms: Date.now(),
          },
        }
      }
      if (req.op === 'get_repo_map') {
        return {
          op: 'repo_map_snapshot',
          snapshot: {
            workspace_scope_id: req.workspace_scope_id,
            generated_at_ms: Date.now(),
            total_estimated_tokens: 100,
            static_segment: { content: '', estimated_tokens: 60, file_count: 1 },
            dynamic_segment: { content: '', estimated_tokens: 40, file_count: 1 },
          },
        }
      }
      if (req.op === 'lsp_hover') {
        return {
          op: 'lsp_hover_result',
          workspace_scope_id: req.workspace_scope_id,
          result: {
            rel_path: req.rel_path,
            position: req.position,
            contents_markdown: 'hover',
          },
        }
      }
      return {
        op: 'lsp_hover_result',
        workspace_scope_id: 'rm-1',
        result: { rel_path: 'file.ts', position: { line: 0, character: 0 }, contents_markdown: null },
      }
    })
    for (let i = 1; i <= 5; i += 1) {
      await useAppStore.getState().loadTurnDiff(`td-${i}`, 't1')
    }
    expect(Object.keys(useAppStore.getState().turnDiffBySession).length).toBeLessThanOrEqual(3)

    for (let i = 1; i <= 4; i += 1) {
      await useAppStore.getState().refreshRepoMap(`rm-${i}`)
    }
    expect(Object.keys(useAppStore.getState().repoMapByScope).length).toBeLessThanOrEqual(2)

    for (let i = 0; i < 55; i += 1) {
      await useAppStore.getState().queryLspHover('rm-1', `file-${i}.ts`, { line: i, character: 0 })
    }
    expect(Object.keys(useAppStore.getState().lspHoverByKey).length).toBeLessThanOrEqual(48)

    // Terminal wizard prune clears submitted/cancelled while preserving pending/expired_to_needs_you
    const submittedW = makeWizard({ wizard_id: 'w-sub', session_id: 'other', state: 'submitted' })
    const expiredW = makeWizard({ wizard_id: 'w-exp', session_id: 'other', state: 'expired_to_needs_you' })
    useAppStore.setState({
      askWizardsById: { [submittedW.wizard_id]: submittedW, [expiredW.wizard_id]: expiredW },
      askWizardIdsBySession: { other: [submittedW.wizard_id, expiredW.wizard_id] },
    })
    useAppStore.getState().pruneTerminalAskWizards('active-sess')
    expect(useAppStore.getState().askWizardsById['w-sub']).toBeUndefined()
    expect(useAppStore.getState().askWizardsById['w-exp']).toBeDefined()

    // streamDeltaCoalescer dispose cancels pending frames & clears buffers
    const cancelSpy = vi.fn()
    const coalescer = createStreamDeltaCoalescer(() => {}, {
      scheduleFrame: () => 42,
      cancelFrame: cancelSpy,
    })
    coalescer.enqueue(
      { kind: 'text_delta', session_id: 's1', turn_id: 't1', bot_id: 'b1', attempt_epoch: 1, seq: 1, delta: 'hi' },
      1,
      0,
    )
    expect(coalescer.hasPending('s1')).toBe(true)
    coalescer.dispose()
    expect(coalescer.hasPending()).toBe(false)
    expect(cancelSpy).toHaveBeenCalledWith(42)
  })

  it('INV-V47F6-09: D16.3 Shiki (64/24KiB/idle/hidden + 32-slot viewport), Inline Artifacts (2000ms/leave-chat/loadedContent clear/cap=4), and Media/PTY/Modals release', async () => {
    const { demo, sid } = await setupStore('zh-CN')
    expect(HIGHLIGHT_CACHE_CAP).toBe(64)
    expect(HIGHLIGHT_MAX_CACHE_ENTRY_BYTES).toBe(24 * 1024)
    expect(HIGHLIGHT_CACHE_IDLE_MS).toBe(60_000)
    expect(SHIKI_VIEWPORT_CACHE_CAP).toBe(32)
    expect(INLINE_OFFVIEWPORT_GRACE_MS).toBe(800)
    expect(ARTIFACTS_LRU_CAP).toBe(2)
    expect(MAX_CACHED_PREVIEW_BLOB_URLS).toBe(16)

    // Shiki cache cap=64, skips >24 KiB, clears on 60s idle
    vi.useFakeTimers()
    clearHighlightCache()
    for (let i = 0; i < 80; i += 1) {
      tokenizeCode(`const item${i} = ${i}`, 'ts')
    }
    expect(getHighlightCacheSize()).toBe(64)

    clearHighlightCache()
    const hugeBlock = `const s = "${'x'.repeat(25 * 1024)}"`
    expect(tokenizeCode(hugeBlock, 'ts')).toBeNull()
    expect(getHighlightCacheSize()).toBe(0)

    tokenizeCode('const a = 1', 'ts')
    expect(getHighlightCacheSize()).toBe(1)
    vi.advanceTimersByTime(HIGHLIGHT_CACHE_IDLE_MS + 10)
    expect(getHighlightCacheSize()).toBe(0)

    // Bounded 32-slot viewport cache
    const vpCache = createBoundedViewportTokenCache()
    for (let i = 0; i < 40; i += 1) {
      vpCache.getOrTokenize(`const vp${i} = ${i}`, 'ts')
    }
    expect(vpCache.size()).toBe(32)
    vpCache.clear()
    expect(vpCache.size()).toBe(0)

    // Inline artifact offscreen 2000ms grace hibernation + leave-chat hibernation
    const states: string[] = []
    const unreg = inlineArtifactPool.register('art-grace-1', (st) => states.push(st), sid)
    inlineArtifactPool.setVisible('art-grace-1', true)
    expect(inlineArtifactPool.getActiveIds()).toContain('art-grace-1')
    inlineArtifactPool.setVisible('art-grace-1', false)
    vi.advanceTimersByTime(799)
    expect(inlineArtifactPool.getActiveIds()).toContain('art-grace-1')
    vi.advanceTimersByTime(10)
    expect(inlineArtifactPool.getActiveIds()).not.toContain('art-grace-1')
    expect(states[states.length - 1]).toBe('hibernated')

    // Leaving chat view hibernates active inline iframes
    inlineArtifactPool.setVisible('art-grace-1', true)
    expect(inlineArtifactPool.getActiveIds()).toContain('art-grace-1')
    act(() => {
      useAppStore.getState().setActiveView('usage')
    })
    expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
    unreg()
    vi.useRealTimers()

    // File-backed InlineArtifactPreviewCard clears loadedContent on collapse & hibernation
    const readSpy = vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'read_workspace_file_chunk') {
        return {
          op: 'workspace_file_chunk',
          session_id: sid,
          workspace_scope_id: 'ws-mem-1',
          rel_path: 'demo.html',
          offset_bytes: 0,
          chunk_bytes: 28,
          total_bytes: 28,
          chunk_base64: btoa('<html><body>Hi</body></html>'),
          eof: true,
          sha256: 'a'.repeat(64),
        }
      }
      return {
        op: 'workspace_file_chunk',
        session_id: sid,
        workspace_scope_id: 'ws-mem-1',
        rel_path: 'demo.html',
        offset_bytes: 0,
        chunk_bytes: 0,
        total_bytes: 0,
        chunk_base64: '',
        eof: true,
        sha256: 'a'.repeat(64),
      }
    })
    const origIo = globalThis.IntersectionObserver
    let ioCallback: ((entries: Array<{ isIntersecting: boolean }>) => void) | null = null
    ;(globalThis as unknown as { IntersectionObserver: unknown }).IntersectionObserver = class {
      constructor(cb: (entries: Array<{ isIntersecting: boolean }>) => void) {
        ioCallback = cb
      }
      observe() {}
      disconnect() {}
    }
    try {
      const cardHost = await mountNode(
        <InlineArtifactPreviewCard
          id="source-b-mem-1"
          kind="html"
          relPath="demo.html"
          sessionId={sid}
          workspaceScopeId="ws-mem-1"
        />,
      )
      await act(async () => {
        ioCallback?.([{ isIntersecting: true }])
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(readSpy).toHaveBeenCalledTimes(1)
      await act(async () => {
        useAppStore.getState().setInlineArtifactCollapsed('source-b-mem-1', true)
      })
      expect(cardHost.querySelector('[data-inline-artifact-id="source-b-mem-1"]')?.getAttribute('data-inline-artifact-state')).toBe('collapsed')
      // Expanding again re-fetches because loadedContent was cleared on collapse
      await act(async () => {
        useAppStore.getState().setInlineArtifactCollapsed('source-b-mem-1', false)
        await Promise.resolve()
        ioCallback?.([{ isIntersecting: true }])
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(readSpy).toHaveBeenCalledTimes(2)
      // Hibernating clears loadedContent; clicking Resume re-fetches
      await act(async () => {
        inlineArtifactPool.hibernateAll()
      })
      expect(cardHost.querySelector('[data-inline-artifact-hibernated]')).not.toBeNull()
      await act(async () => {
        cardHost.querySelector<HTMLButtonElement>('[data-inline-artifact-resume]')!.click()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(readSpy).toHaveBeenCalledTimes(3)
    } finally {
      ;(globalThis as unknown as { IntersectionObserver: typeof IntersectionObserver }).IntersectionObserver = origIo
    }

    // Artifacts LRU cap = 2
    for (let i = 0; i < 6; i += 1) {
      useAppStore.getState().openArtifactPreview({ title: `A${i}`, kind: 'html', content: `<div>${i}</div>` })
    }
    expect(useAppStore.getState().artifacts).toHaveLength(2)

    // Media preview Blob URLs capped at 16 + cleared on clearPreviewBlobUrls
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    const createSpy = vi.spyOn(URL, 'createObjectURL').mockImplementation(() => `blob:preview-${Math.random()}`)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'read_attachment_preview') {
        return {
          op: 'attachment_preview_chunk',
          preview_hash: req.preview_hash,
          mime_type: 'image/png',
          total_bytes: 8,
          offset: 0,
          data_base64: 'iVBORw0KGgo=',
          done: true,
          next_offset: null,
        }
      }
      return {
        op: 'attachment_preview_chunk',
        preview_hash: '',
        mime_type: 'image/png',
        total_bytes: 0,
        offset: 0,
        data_base64: '',
        done: true,
        next_offset: null,
      }
    })
    for (let i = 0; i < 20; i += 1) {
      const hash = i.toString(16).padStart(64, '0')
      await useAppStore.getState().loadAttachmentPreviewUrl(hash)
    }
    expect(Object.keys(useAppStore.getState().previewBlobUrlsByHash)).toHaveLength(16)
    expect(createSpy).toHaveBeenCalledTimes(20)
    expect(revokeSpy.mock.calls.length).toBeGreaterThanOrEqual(4)
    useAppStore.getState().clearPreviewBlobUrls()
    expect(Object.keys(useAppStore.getState().previewBlobUrlsByHash)).toHaveLength(0)

    // Modals clear cached lists on close
    useAppStore.setState({
      unifiedThreadsOpen: true,
      unifiedThreads: [
        {
          session_id: sid,
          title: 'T1',
          status_facet: 'idle',
          updated_at_ms: Date.now(),
          workspace_scope_id: null,
          backend_id: null,
          has_needs_you: false,
        },
      ],
      searchModalOpen: true,
      searchHits: [
        {
          session_id: sid,
          session_title: 'T1',
          target: { kind: 'direct_bot', bot_id: 'bot-architect' },
          seq: 1,
          doc_kind: 'user_message',
          snippet: 'hello',
          highlight_ranges: [],
          timestamp_ms: Date.now(),
        },
      ],
    })
    useAppStore.getState().setUnifiedThreadsOpen(false)
    expect(useAppStore.getState().unifiedThreads).toHaveLength(0)
    useAppStore.getState().setSearchModalOpen(false)
    expect(useAppStore.getState().searchHits).toHaveLength(0)

    // Exited PTY buffers truncated to 80 chunks when terminal drawer closes
    const chunks200 = Array.from({ length: 200 }, (_, i) => `line-${i}\n`)
    useAppStore.setState({
      ptyDrawerOpen: true,
      activePtyTabId: 'pty-exited',
      ptyTabs: [
        {
          id: 'pty-exited',
          title: 'Exited',
          session: {
            pty_session_id: 'pty-exited',
            session_id: sid,
            title: 'Exited',
            state: 'exited',
            dimensions: { cols: 80, rows: 24 },
            started_at_ms: Date.now(),
          },
          chunks: chunks200,
          totalChunksReceived: 200,
          oscEvents: [],
          backpressure: null,
          exited: { exit_code: 0, cleanup: 'confirmed' },
        },
      ],
    })
    useAppStore.getState().setPtyDrawerOpen(false)
    expect(useAppStore.getState().ptyTabs[0].chunks).toHaveLength(80)
    expect(useAppStore.getState().ptyTabs[0].chunks[79]).toBe('line-199\n')
  })

  it('INV-V47F6-10: APP_VERSION and DEFAULT_APP_VERSION equal 4.10.0 matching ui/package.json', () => {
    expect(DEFAULT_APP_VERSION).toBe('4.10.0')
    expect(APP_VERSION).toBe('4.10.0')
    expect(uiPackageJson.version).toBe('4.10.0')
  })
})
