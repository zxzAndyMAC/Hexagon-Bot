// V411 §2+§4+§5+§6+§7+§8+§9 Frontend Regression Suite.
// Covers:
// - §8 (INV-V411-SEC8-04, 06, 08, 09, 10): >32 KiB assistant chunk reassembly, fixed max_bytes=24576
//   on 1-3B tails, done=true next_offset omitted/null vs non-null fail-closed, done=false bounds,
//   SHA-256 fail-closed, <=32 KiB fast path, CJK/Markdown seam integrity, reload idempotency, Demo bounds.
// - §7 (INV-V411-SEC7-01..07): cross-repo isolation, stale worktreesByScope reset & destructive_git_blocked
//   preservation, same-repo concurrent lock, waiting_approval edit allowance, S1 sibling worktree, S2 snapshot/reconcile.
// - §6 (INV-V411-SEC6-01, 02, 03, 05, 06, 07): streaming phase, real-time TTFT on first non-empty text_delta,
//   TurnCompleted.live_tok_per_sec capture, 0 idle/streaming timers, 0 infinite animations.
// - §5 (INV-V411-SEC5-05, 06, 07): dual-map optimistic approval sync + stale error auto-refresh.
// - §9 (INV-V411-SEC9-10) + §4 + §2: 7-locale AskWizard SystemNotice, WorktreeGitHubPanel policy hint,
//   and RichToolReceiptCard shadow-diff- edit icon.
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  encodeClientFrame,
  MAX_ASSISTANT_FULL_TEXT_BYTES,
  MAX_TIMELINE_TEXT_CHUNK_BYTES,
  type ActiveRunEntry,
  type CanonicalSessionSnapshot,
  type QueryRequest,
  type QueryResponse,
  type SessionSummary,
  type TimelineEntry,
  type ToolReceiptSummary,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { loadFullSessionSnapshot } from '@/stores/sessionSnapshotLoader'
import { deriveWorkspaceTurnActivityState } from '@/stores/workspaceWorkbenchSlice'
import {
  evaluateLiveRatePhase,
  formatLiveRateText,
  LIVE_RATE_ACTIVE_MS,
  LIVE_RATE_TAIL_MS,
} from '@/lib/liveRateTail'
import { localizeSystemNoticeMessage } from '@/lib/formatProtocolError'
import { DemoTransport, ProtocolErrorException, type HexClient } from '@/transport'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { QuotaHoverCardPortal } from '@/components/shell/SidebarFooterPopovers'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { TooltipProvider } from '@/components/ui/tooltip'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
const UUID_RE = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i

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
const LATIN_LOCALES: readonly LocaleCode[] = ['en', 'es', 'fr', 'pt']

let root: Root | null = null
let container: HTMLDivElement | null = null

async function mountNode(element: ReactElement): Promise<HTMLDivElement> {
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
    root!.render(<TooltipProvider delayDuration={0}>{element}</TooltipProvider>)
  })
  return container
}

function flattenKeys(obj: Record<string, unknown>, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      Object.assign(out, flattenKeys(v as Record<string, unknown>, key))
    } else if (typeof v === 'string') {
      out[key] = v
    }
  }
  return out
}

async function sha256Hex(text: string): Promise<string> {
  const bytes = new TextEncoder().encode(text)
  const buf = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer
  const digest = await globalThis.crypto.subtle.digest('SHA-256', buf)
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('')
}

function utf8Len(text: string): number {
  return new TextEncoder().encode(text).length
}

function sliceUtf8AtBoundary(text: string, startBytes: number, maxBytes: number): { chunk: string; end: number; total: number } {
  const bytes = new TextEncoder().encode(text)
  const total = bytes.length
  let end = Math.min(total, startBytes + maxBytes)
  while (end < total && end > startBytes && (bytes[end] & 0xc0) === 0x80) {
    end -= 1
  }
  return {
    chunk: new TextDecoder().decode(bytes.slice(startBytes, end)),
    end,
    total,
  }
}

function makeGitScope(scopeId: string, displayName: string, branch = 'main') {
  return {
    kind: 'git_repo' as const,
    scope_id: scopeId,
    common_dir_hash: 'a'.repeat(64),
    display_name: displayName,
    branch,
    dirty_count: 0,
  }
}

function makeSessionSummary(overrides: Partial<SessionSummary> & { session_id: string }): SessionSummary {
  const { session_id, ...rest } = overrides
  return {
    session_id,
    host_id: { kind: 'local_host' },
    title: 'Session',
    target: { kind: 'direct_bot', bot_id: 'bot-1' },
    workspace: makeGitScope('scope-sandbox', 'sandbox411'),
    last_seq: 0,
    permission_mode: 'controlled_approval',
    is_running: false,
    pinned: false,
    archived: false,
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_000_000,
    ...rest,
  }
}

function makeSnapshot(
  sessionId: string,
  entries: TimelineEntry[],
  summaryOverrides: Partial<SessionSummary> = {},
): CanonicalSessionSnapshot {
  const headSeq = entries.length > 0 ? entries[entries.length - 1].seq : 0
  return {
    summary: makeSessionSummary({ session_id: sessionId, ...summaryOverrides }),
    from_seq: 0,
    head_seq: headSeq,
    truncated: false,
    entries,
    active_turns: [],
    active_cua: null,
    context_usage: {
      used_tokens: 1_000,
      window_tokens: 128_000,
      cache_regression_warning: false,
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  text: string,
  extra?: { full_text_bytes?: number | null; full_text_sha256?: string | null },
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1_700_000_000_000 + seq,
    kind: {
      kind: 'assistant_message',
      bot_id: 'bot-1',
      turn_id: `turn-${seq}`,
      attempt_epoch: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      text,
      reasoning_summary: null,
      tool_receipts: [],
      routing_rationale: null,
      ...(extra ?? {}),
    },
  }
}

function makeMockQueryClient(handler: (req: QueryRequest) => Promise<QueryResponse>): HexClient {
  return {
    mode: 'demo',
    query: handler,
  } as unknown as HexClient
}

function makeWorktree(overrides: Partial<WorktreeSummary> & { worktree_id: string; workspace_scope_id: string }): WorktreeSummary {
  const { worktree_id, workspace_scope_id, ...rest } = overrides
  return {
    worktree_id,
    workspace_scope_id,
    is_main: true,
    is_current: true,
    kind: 'shared_checkout',
    branch_name: 'main',
    head_oid: 'abc1234',
    display_label: 'main',
    lifecycle: { kind: 'active' },
    active_turn_count: 0,
    destructive_git_blocked: false,
    active_leases: [],
    account_scope: null,
    ...rest,
  }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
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
  vi.useRealTimers()
  useAppStore.getState().resetComposerQueueTransient()
  await useAppStore.getState().resetActiveRunsTransient()
  useAppStore.setState({
    sessions: [],
    snapshots: {},
    liveTurns: {},
    liveTurnsBySession: {},
    activeRuns: [],
    activeRunsSnapshotAtMs: null,
    needsYouEntries: [],
    worktreesByScope: {},
    usageMicroCard: null,
    usageReport: null,
    activeSessionId: null,
    resolvingToolApprovalId: null,
  })
})

describe('V411 §8 (INV-V411-SEC8-04, 06, 08, 09, 10): >32 KiB assistant chunk reassembly & fail-closed bounds', () => {
  it('reassembles >32 KiB CJK/Markdown full text across chunks with done=true next_offset omitted AND next_offset=null, preserves reload idempotency, and skips extra RPCs on <=32 KiB fast path', async () => {
    const sections = Array.from({ length: 20 }, (_, i) =>
      `## 第${i + 1}节　海岸观测与架构表格\n\n| 列A | 列B | 标记 |\n|---|---|---|\n| 潮位-${i + 1} | 🌊 数据块 ${'中文边界测试'.repeat(150)} | \`sec-${i + 1}\` |\n`,
    )
    const fullText = sections.join('\n')
    const totalBytes = utf8Len(fullText)
    expect(totalBytes).toBeGreaterThan(45_000)
    const fullSha = await sha256Hex(fullText)
    const prefix = sliceUtf8AtBoundary(fullText, 0, 28_000)
    expect(prefix.end).toBeLessThan(totalBytes)

    // 1. Test both done=true with next_offset omitted AND done=true with next_offset: null
    for (const omitNextOffsetOnDone of [true, false]) {
      const seenRequests: QueryRequest[] = []
      const client = makeMockQueryClient(async (req) => {
        seenRequests.push(req)
        if (req.op === 'load_session') {
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot('sess-long', [
              makeAssistantEntry('sess-long', 1, 'Short reply <= 32 KiB'),
              makeAssistantEntry('sess-long', 2, prefix.chunk, {
                full_text_bytes: totalBytes,
                full_text_sha256: fullSha,
              }),
            ]),
          }
        }
        if (req.op === 'read_timeline_entry_text_chunk') {
          expect(req.max_bytes).toBe(MAX_TIMELINE_TEXT_CHUNK_BYTES)
          const slice = sliceUtf8AtBoundary(fullText, req.offset, Math.min(req.max_bytes, 12_000))
          const done = slice.end >= totalBytes
          const base = {
            op: 'timeline_entry_text_chunk' as const,
            session_id: req.session_id,
            seq: req.seq,
            content_sha256: fullSha,
            total_bytes: totalBytes,
            offset: req.offset,
            text_chunk: slice.chunk,
            done,
          }
          if (done) {
            return omitNextOffsetOnDone ? base : { ...base, next_offset: null }
          }
          return { ...base, next_offset: slice.end }
        }
        throw new Error(`unexpected op ${req.op}`)
      })

      const snap1 = await loadFullSessionSnapshot(client, 'sess-long')
      const snap2 = await loadFullSessionSnapshot(client, 'sess-long')
      expect(snap1?.entries[1].kind.kind === 'assistant_message' && snap1.entries[1].kind.text).toBe(fullText)
      expect(snap2?.entries[1].kind.kind === 'assistant_message' && snap2.entries[1].kind.text).toBe(fullText)
      expect(snap1?.entries[1].kind.kind === 'assistant_message' && snap1.entries[1].kind.text).not.toContain('… [truncated]')
      const chunkReqs = seenRequests.filter((r) => r.op === 'read_timeline_entry_text_chunk')
      expect(chunkReqs.length).toBeGreaterThanOrEqual(4)
    }

    // 2. Fast path: <= 32 KiB (full_text_bytes omitted/null) performs strictly 0 extra queries
    const fastOps: string[] = []
    const fastClient = makeMockQueryClient(async (req) => {
      fastOps.push(req.op)
      if (req.op === 'load_session') {
        return {
          op: 'session_loaded',
          snapshot: makeSnapshot('sess-short', [makeAssistantEntry('sess-short', 1, 'Normal message')]),
        }
      }
      throw new Error(`unexpected op ${req.op}`)
    })
    const fastSnap = await loadFullSessionSnapshot(fastClient, 'sess-short')
    expect(fastOps).toEqual(['load_session'])
    expect(fastSnap?.entries[0].kind.kind === 'assistant_message' && fastSnap.entries[0].kind.text).toBe('Normal message')
  })

  it('keeps fixed max_bytes=24576 (>=4) for a 1-3 byte tail and fails closed on every protocol bound or SHA-256 violation', async () => {
    const prefixText = 'Prefix body for short tail check: '
    const tailText = 'OK' // 2 bytes (< 4)
    const fullText = prefixText + tailText
    const fullBytes = utf8Len(fullText)
    const fullSha = await sha256Hex(fullText)

    // 1. 2-byte tail MUST still request max_bytes = 24_576 (never clamped to 2)
    let observedMaxBytes = -1
    const tailClient = makeMockQueryClient(async (req) => {
      if (req.op === 'load_session') {
        return {
          op: 'session_loaded',
          snapshot: makeSnapshot('sess-tail', [
            makeAssistantEntry('sess-tail', 1, prefixText, {
              full_text_bytes: fullBytes,
              full_text_sha256: fullSha,
            }),
          ]),
        }
      }
      if (req.op === 'read_timeline_entry_text_chunk') {
        observedMaxBytes = req.max_bytes
        return {
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-tail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset: req.offset,
          text_chunk: tailText,
          next_offset: null,
          done: true,
        }
      }
      throw new Error('unexpected')
    })
    const tailSnap = await loadFullSessionSnapshot(tailClient, 'sess-tail')
    expect(observedMaxBytes).toBe(MAX_TIMELINE_TEXT_CHUNK_BYTES)
    expect(tailSnap?.entries[0].kind.kind === 'assistant_message' && tailSnap.entries[0].kind.text).toBe(fullText)

    // 2. Fail-closed scenarios: entry.kind.text MUST remain prefixText (never corrupted!)
    const badChunkText = 'X'.repeat(MAX_TIMELINE_TEXT_CHUNK_BYTES + 16)
    const failCases: Array<{ name: string; buildChunk: (offset: number) => QueryResponse }> = [
      {
        name: 'done=false missing next_offset',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: 'O',
          done: false,
        }),
      },
      {
        name: 'done=false non-monotonic next_offset',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: 'O',
          next_offset: offset,
          done: false,
        }),
      },
      {
        name: 'done=false next_offset >= total_bytes',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: tailText,
          next_offset: fullBytes,
          done: false,
        }),
      },
      {
        name: 'chunkUtf8Bytes > requested max_bytes',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: badChunkText,
          done: true,
        }),
      },
      {
        name: 'done=true with non-null next_offset',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: tailText,
          next_offset: fullBytes,
          done: true,
        }),
      },
      {
        name: 'SHA-256 mismatch on assembled body',
        buildChunk: (offset) => ({
          op: 'timeline_entry_text_chunk',
          session_id: 'sess-fail',
          seq: 1,
          content_sha256: fullSha,
          total_bytes: fullBytes,
          offset,
          text_chunk: 'NO', // same 2-byte length, different bytes -> digest mismatch!
          next_offset: null,
          done: true,
        }),
      },
    ]

    for (const fc of failCases) {
      const client = makeMockQueryClient(async (req) => {
        if (req.op === 'load_session') {
          return {
            op: 'session_loaded',
            snapshot: makeSnapshot('sess-fail', [
              makeAssistantEntry('sess-fail', 1, prefixText, {
                full_text_bytes: fullBytes,
                full_text_sha256: fullSha,
              }),
            ]),
          }
        }
        if (req.op === 'read_timeline_entry_text_chunk') {
          return fc.buildChunk(req.offset)
        }
        throw new Error('unexpected')
      })
      const snap = await loadFullSessionSnapshot(client, 'sess-fail')
      const actualText = snap?.entries[0].kind.kind === 'assistant_message' ? snap.entries[0].kind.text : ''
      expect(actualText, fc.name).toBe(prefixText)
    }

    // 3. Protocol encoder & DemoTransport bounds enforcement
    expect(() =>
      encodeClientFrame({
        type: 'query',
        request_id: 'r1',
        query: { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 0, offset: 0, max_bytes: 24_576 },
      }),
    ).toThrow()
    expect(() =>
      encodeClientFrame({
        type: 'query',
        request_id: 'r2',
        query: { op: 'read_timeline_entry_text_chunk', session_id: 's1', seq: 1, offset: 0, max_bytes: 3 },
      }),
    ).toThrow()
    expect(() =>
      encodeClientFrame({
        type: 'query',
        request_id: 'r3',
        query: {
          op: 'read_timeline_entry_text_chunk',
          session_id: 's1',
          seq: 1,
          offset: MAX_ASSISTANT_FULL_TEXT_BYTES + 1,
          max_bytes: 24_576,
        },
      }),
    ).toThrow()

    const demo = new DemoTransport()
    const sessionsRes = await demo.query({ op: 'list_sessions', search: null, limit: null })
    if (sessionsRes.op !== 'session_list' || sessionsRes.sessions.length === 0) {
      throw new Error('expected demo sessions')
    }
    let demoSid = ''
    let asstEntry: TimelineEntry | undefined
    for (const s of sessionsRes.sessions) {
      const loaded = await demo.query({ op: 'load_session', session_id: s.session_id, since_seq: null, limit: null })
      if (loaded.op === 'session_loaded') {
        const found = loaded.snapshot.entries.find((e) => e.kind.kind === 'assistant_message')
        if (found) {
          demoSid = s.session_id
          asstEntry = found
          break
        }
      }
    }
    expect(asstEntry).toBeDefined()
    await expect(
      demo.query({ op: 'read_timeline_entry_text_chunk', session_id: demoSid, seq: 0, offset: 0, max_bytes: 16 }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)
    await expect(
      demo.query({ op: 'read_timeline_entry_text_chunk', session_id: demoSid, seq: asstEntry!.seq, offset: 0, max_bytes: 3 }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)
    const demoChunk = await demo.query({
      op: 'read_timeline_entry_text_chunk',
      session_id: demoSid,
      seq: asstEntry!.seq,
      offset: 0,
      max_bytes: 8,
    })
    expect(demoChunk.op).toBe('timeline_entry_text_chunk')
    if (demoChunk.op === 'timeline_entry_text_chunk') {
      if (!demoChunk.done) {
        expect(typeof demoChunk.next_offset).toBe('number')
        expect(demoChunk.next_offset!).toBeLessThan(demoChunk.total_bytes)
      } else {
        expect(demoChunk.next_offset).toBeNull()
      }
    }
  })
})

describe('V411 §7 (INV-V411-SEC7-01..07): Eliminate stale worktreesByScope IDE lock while preserving same-repo & destructive_git_blocked guards', () => {
  it('enforces cross-repo isolation, resets stale worktreesByScope active_turn_count while preserving destructive_git_blocked, keeps same-repo lock, waiting_approval edit allowance, and S1/S2 fixes', () => {
    const scopeSandbox = 'git-sandbox411'
    const scopeCoast = 'git-coast'
    const sandboxSession = makeSessionSummary({
      session_id: 'sess-sandbox',
      workspace: makeGitScope(scopeSandbox, 'sandbox411'),
      is_running: false,
    })
    const coastGroupSession = makeSessionSummary({
      session_id: 'sess-coast-group',
      title: 'Coast Book Club',
      target: { kind: 'group_chat', group_id: 'grp-coast' },
      workspace: makeGitScope(scopeCoast, 'coast-git'),
      permission_mode: 'read_only_plan',
      is_running: true,
    })
    const coastDirectSession = makeSessionSummary({
      session_id: 'sess-coast-direct',
      workspace: makeGitScope(scopeCoast, 'coast-git'),
      is_running: false,
    })
    const coastRun: ActiveRunEntry = {
      session_id: 'sess-coast-group',
      turn_id: 'turn-coast-1',
      bot_id: 'bot-1',
      group_id: 'grp-coast',
      group_task_id: null,
      session_title: 'Coast Book Club',
      current_tool_name: null,
      phase: 'streaming',
      started_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_005_000,
    }

    // Seed stale worktreesByScope on sandbox411 with active_turn_count=1, turn_start lease, AND destructive_git_blocked=true
    useAppStore.setState({
      sessions: [sandboxSession, coastGroupSession, coastDirectSession],
      snapshots: {
        'sess-sandbox': makeSnapshot('sess-sandbox', [], {
          workspace: makeGitScope(scopeSandbox, 'sandbox411'),
          is_running: false,
        }),
        'sess-coast-group': makeSnapshot('sess-coast-group', [], {
          workspace: makeGitScope(scopeCoast, 'coast-git'),
          permission_mode: 'read_only_plan',
          is_running: true,
        }),
      },
      worktreesByScope: {
        [scopeSandbox]: [
          makeWorktree({
            worktree_id: 'wt-sandbox-main',
            workspace_scope_id: scopeSandbox,
            active_turn_count: 1,
            destructive_git_blocked: true,
            active_leases: [
              { slot: 'turn_start', level: 'exclusive_write', active_count: 1 },
              { slot: 'git_mutate', level: 'exclusive_write', active_count: 1 },
            ],
          }),
        ],
        [scopeCoast]: [
          makeWorktree({
            worktree_id: 'wt-coast-main',
            workspace_scope_id: scopeCoast,
            active_turn_count: 1,
            destructive_git_blocked: true,
            active_leases: [{ slot: 'turn_start', level: 'exclusive_write', active_count: 1 }],
          }),
        ],
      },
    })

    // INV-V411-SEC7-02 & 07: applyActiveRunsChanged clears stale sandbox411 active_turn_count & turn_start lease,
    // strictly preserves destructive_git_blocked & non-turn_start leases, and leaves busy coast-git untouched!
    useAppStore.getState().applyActiveRunsChanged([coastRun], 1_700_000_010_000)
    const afterCommit = useAppStore.getState()
    const sandboxWt = afterCommit.worktreesByScope[scopeSandbox][0]
    expect(sandboxWt.active_turn_count).toBe(0)
    expect(sandboxWt.active_leases.some((l) => l.slot === 'turn_start')).toBe(false)
    expect(sandboxWt.active_leases.some((l) => l.slot === 'git_mutate')).toBe(true)
    expect(sandboxWt.destructive_git_blocked).toBe(true)
    expect(afterCommit.worktreesByScope[scopeCoast][0].active_turn_count).toBe(1)

    // INV-V411-SEC7-01: sandbox411 IDE unlocked even while coast-git ReadOnlyPlan group runs (and even with stale worktreesByScope when synced)
    const sandboxState = deriveWorkspaceTurnActivityState({
      scopeId: scopeSandbox,
      activeSessionId: 'sess-sandbox',
      sessions: afterCommit.sessions,
      snapshots: afterCommit.snapshots,
      liveTurns: {},
      activeRuns: [coastRun],
      activeRunsSynced: true,
      needsYouEntries: [],
      worktreesByScope: {
        [scopeSandbox]: [
          makeWorktree({
            worktree_id: 'wt-sandbox-stale',
            workspace_scope_id: scopeSandbox,
            active_turn_count: 1,
            destructive_git_blocked: true,
          }),
        ],
      },
    })
    expect(sandboxState.isActiveTurnRunning).toBe(false)
    expect(sandboxState.isAiStreamingOutput).toBe(false)

    // INV-V411-SEC7-03: same-repo ReadOnlyPlan group locks both group & idle sibling direct session on coast-git
    const coastDirectState = deriveWorkspaceTurnActivityState({
      scopeId: scopeCoast,
      activeSessionId: 'sess-coast-direct',
      sessions: afterCommit.sessions,
      snapshots: afterCommit.snapshots,
      liveTurns: {},
      activeRuns: [coastRun],
      activeRunsSynced: true,
      needsYouEntries: [],
      worktreesByScope: afterCommit.worktreesByScope,
    })
    expect(coastDirectState.isActiveTurnRunning).toBe(true)
    expect(coastDirectState.isAiStreamingOutput).toBe(true)

    // INV-V411-SEC7-04: single-session waiting_approval allows IDE editing even with cached active_turn_count === 1
    const approvalRun: ActiveRunEntry = {
      ...coastRun,
      session_id: 'sess-sandbox',
      phase: 'waiting_approval',
    }
    const waitingState = deriveWorkspaceTurnActivityState({
      scopeId: scopeSandbox,
      activeSessionId: 'sess-sandbox',
      sessions: [makeSessionSummary({ session_id: 'sess-sandbox', workspace: makeGitScope(scopeSandbox, 'sandbox411'), is_running: true })],
      snapshots: {},
      liveTurns: {},
      activeRuns: [approvalRun],
      activeRunsSynced: false,
      needsYouEntries: [],
      worktreesByScope: {
        [scopeSandbox]: [makeWorktree({ worktree_id: 'wt-1', workspace_scope_id: scopeSandbox, active_turn_count: 1 })],
      },
    })
    expect(waitingState.isActiveTurnRunning).toBe(true)
    expect(waitingState.isApprovalWaitOnly).toBe(true)
    expect(waitingState.isAiStreamingOutput).toBe(false)

    // INV-V411-SEC7-05 (S1): non-current sibling worktree with active_turn_count=1 does NOT lock current checkout before sync
    const s1State = deriveWorkspaceTurnActivityState({
      scopeId: scopeSandbox,
      activeSessionId: 'sess-sandbox',
      sessions: [sandboxSession],
      snapshots: {},
      liveTurns: {},
      activeRuns: [],
      activeRunsSynced: false,
      needsYouEntries: [],
      worktreesByScope: {
        [scopeSandbox]: [
          makeWorktree({ worktree_id: 'wt-cur', workspace_scope_id: scopeSandbox, is_current: true, active_turn_count: 0 }),
          makeWorktree({ worktree_id: 'wt-sib', workspace_scope_id: scopeSandbox, is_main: false, is_current: false, active_turn_count: 1 }),
        ],
      },
    })
    expect(s1State.isActiveTurnRunning).toBe(false)
    expect(s1State.isAiStreamingOutput).toBe(false)

    // INV-V411-SEC7-06 (S2): idle snapshot overrides stale session.is_running=true AND reconcileSessionQueueAfterSnapshot resets stale session.is_running even with empty liveTurns
    const staleRunningSession = makeSessionSummary({
      session_id: 'sess-stale',
      workspace: makeGitScope(scopeSandbox, 'sandbox411'),
      is_running: true,
    })
    const idleSnap = makeSnapshot('sess-stale', [], {
      workspace: makeGitScope(scopeSandbox, 'sandbox411'),
      is_running: false,
    })
    const s2Derived = deriveWorkspaceTurnActivityState({
      scopeId: scopeSandbox,
      activeSessionId: 'sess-stale',
      sessions: [staleRunningSession],
      snapshots: { 'sess-stale': idleSnap },
      liveTurns: {},
      activeRuns: [],
      activeRunsSynced: true,
      needsYouEntries: [],
      worktreesByScope: {},
    })
    expect(s2Derived.isActiveTurnRunning).toBe(false)
    expect(s2Derived.isAiStreamingOutput).toBe(false)

    useAppStore.setState({ sessions: [staleRunningSession], liveTurns: {}, liveTurnsBySession: {} })
    useAppStore.getState().registerDispatchedTurns('sess-stale', ['turn-old'])
    useAppStore.getState().reconcileSessionQueueAfterSnapshot('sess-stale', idleSnap)
    expect(useAppStore.getState().sessions.find((s) => s.session_id === 'sess-stale')?.is_running).toBe(false)
  })
})

describe('V411 §6 (INV-V411-SEC6-01, 02, 03, 05, 06, 07): Streaming phase, real-time TTFT & TurnCompleted rate capture', () => {
  it('renders streaming/thinking phase with live TTFT, 0 timers, high-contrast ink styling, and captures TurnCompleted.live_tok_per_sec across 8s active -> 172s tail -> idle', async () => {
    vi.useFakeTimers()
    const t0 = 1_700_000_000_000
    vi.setSystemTime(t0)

    // 1. Pure evaluator checks: active with no fresh sample -> streaming (0 timers), thinking vs streaming labels
    const thinkingView = evaluateLiveRatePhase(null, t0, { active: true, phase: 'thinking', liveTtftMs: null })
    expect(thinkingView.phase).toBe('streaming')
    expect(thinkingView.nextTransitionMs).toBeNull()
    expect(formatLiveRateText(thinkingView, 'Idle', { streaming: 'Streaming', thinking: 'Thinking' })).toBe('Thinking')

    const streamingView = evaluateLiveRatePhase(null, t0, { active: true, phase: 'streaming', liveTtftMs: 410 })
    expect(streamingView.phase).toBe('streaming')
    expect(streamingView.ttftMs).toBe(410)
    expect(streamingView.nextTransitionMs).toBeNull()
    expect(formatLiveRateText(streamingView, 'Idle', { streaming: 'Streaming', thinking: 'Thinking' })).toBe('Streaming')

    // 2. Mount SidebarFooterDock during active long-group streaming with 0 Usage ticks
    const groupRun: ActiveRunEntry = {
      session_id: 'sess-grp',
      turn_id: 'turn-live-1',
      bot_id: 'bot-1',
      group_id: 'grp-1',
      group_task_id: null,
      session_title: 'Long Group',
      current_tool_name: null,
      phase: 'streaming',
      started_at_ms: t0,
      updated_at_ms: t0,
    }
    useAppStore.setState({
      activeSessionId: 'sess-grp',
      sessions: [makeSessionSummary({ session_id: 'sess-grp', is_running: true })],
      activeRuns: [groupRun],
      usageMicroCard: null,
      usageReport: null,
    })

    const el = await mountNode(<SidebarFooterDock collapsed={false} />)
    const cardBtn = el.querySelector('[data-slot="usage-micro-card"]')!
    expect(cardBtn.getAttribute('data-live-rate-phase')).toBe('streaming')
    const valEl = el.querySelector('[data-live-rate-value]')!
    expect(valEl.textContent).toBe('Streaming')
    expect(valEl.className).toContain('text-ink')
    expect(valEl.className).toContain('font-medium')
    expect(el.querySelector('[data-live-rate-ttft]')).toBeNull()
    // 0 timers in streaming phase without tok/s sample (INV-V411-SEC6-06)
    expect(vi.getTimerCount()).toBe(0)

    // 3. Simulate live turn_started -> empty text_delta (must NOT stamp ttft) -> non-empty text_delta at +340ms -> real-time TTFT visible!
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: 'sess-grp',
        turn_id: 'turn-live-1',
        bot_id: 'bot-1',
        attempt_epoch: 1,
        backend_id: 'codex-cli',
        model_id: 'gpt-5',
        seq: 1,
        timestamp_ms: t0,
      })
      vi.advanceTimersByTime(100)
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: 'sess-grp',
        turn_id: 'turn-live-1',
        bot_id: 'bot-1',
        attempt_epoch: 1,
        seq: 2,
        delta: '',
      })
    })
    expect(useAppStore.getState().liveTurns['sess-grp']?.ttft_ms).toBeNull()

    await act(async () => {
      vi.advanceTimersByTime(240) // total 340ms after turn_started
      useAppStore.getState().applyStreamDelta({
        kind: 'text_delta',
        session_id: 'sess-grp',
        turn_id: 'turn-live-1',
        bot_id: 'bot-1',
        attempt_epoch: 1,
        seq: 3,
        delta: 'Hello',
      })
    })
    expect(useAppStore.getState().liveTurns['sess-grp']?.ttft_ms).toBe(340)
    expect(cardBtn.getAttribute('data-live-rate-phase')).toBe('streaming')
    expect(el.querySelector('[data-live-rate-ttft]')?.textContent).toBe('340ms')
    expect(vi.getTimerCount()).toBe(0)

    // 4. TurnCompleted arrives with live_tok_per_sec=44.8 after usage::stop zeroed usageMicroCard -> captured into lastCompletedRate
    await act(async () => {
      vi.advanceTimersByTime(500)
      useAppStore.setState({
        activeRuns: [],
        usageMicroCard: { live_tok_per_sec: 0, measurement_source: 'exact', timestamp_ms: t0 - 60_000 },
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: 'sess-grp',
        turn_id: 'turn-live-1',
        bot_id: 'bot-1',
        attempt_epoch: 1,
        seq: 4,
        committed_seq: 10,
        active_generation_ms: 840,
        output_tokens: 38,
        live_tok_per_sec: 44.8,
      })
    })
    expect(useAppStore.getState().lastCompletedRate?.tokPerSec).toBe(44.8)
    expect(useAppStore.getState().lastCompletedRate?.ttftMs).toBe(340)
    expect(cardBtn.getAttribute('data-live-rate-phase')).toBe('active')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('44.8 tok/s')
    expect(el.querySelector('[data-live-rate-ttft]')?.textContent).toBe('340ms')
    expect(vi.getTimerCount()).toBe(1)

    // Cross 8s -> tail, cross 180s -> idle with 0 timers
    await act(async () => {
      vi.advanceTimersByTime(LIVE_RATE_ACTIVE_MS + 10)
    })
    expect(cardBtn.getAttribute('data-live-rate-phase')).toBe('tail')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('44.8 tok/s')

    await act(async () => {
      vi.advanceTimersByTime(LIVE_RATE_TAIL_MS - LIVE_RATE_ACTIVE_MS + 10)
    })
    expect(cardBtn.getAttribute('data-live-rate-phase')).toBe('idle')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('Idle')
    expect(vi.getTimerCount()).toBe(0)

    // 5. QuotaHoverCardPortal renders streaming phase with high-contrast text-ink & live TTFT
    await mountNode(
      <QuotaHoverCardPortal
        visible={true}
        pos={{ position: 'fixed', left: 12, bottom: 48, width: 320 }}
        popRef={{ current: null }}
        tokPerSec="Streaming"
        liveRatePhase="streaming"
        liveTtftMs={340}
        quotaPinned={false}
        clientMode="tauri"
        backends={[]}
        vendorWindows={[]}
        globalSpendWarn={null}
        onEnter={() => {}}
        onLeave={() => {}}
        onTogglePin={() => {}}
        onOpenUsage={() => {}}
        onOpenGeneralSettings={() => {}}
      />,
    )
    const popover = document.body.querySelector('[data-slot="quota-hover-card"]')!
    expect(popover.getAttribute('data-live-rate-phase')).toBe('streaming')
    expect(popover.querySelector('[data-quota-hover-rate]')?.className).toContain('text-ink')
    expect(popover.querySelector('[data-quota-hover-ttft]')?.textContent).toContain('340ms')
  })
})

describe('V411 §5 (INV-V411-SEC5-05, 06, 07): Approval dual-map optimistic sync & stale error auto-refresh', () => {
  it('mirrors optimistic rejection to both liveTurns and liveTurnsBySession so coalesced deltas never revert card to running, and refreshes NeedsYou + snapshot on stale errors', async () => {
    const approvalReceipt: ToolReceiptSummary = {
      call_id: 'call-appr-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Write file notes.txt',
      affected_target: 'notes.txt',
      digest: null,
      payload: {
        kind: 'approval',
        approval_id: 'appr-1',
        tool_name: 'native_write',
        target: 'notes.txt',
        tier: 'l2',
        requires_host_approval_receipt: false,
        resolution: null,
      },
    }

    const liveSlot = {
      session_id: 'sess-appr',
      turn_id: 'turn-appr-1',
      bot_id: 'bot-1',
      attempt_epoch: 1,
      last_seq: 1,
      backend_id: 'codex-cli',
      model_id: 'gpt-5',
      text: '',
      reasoning: '',
      reasoning_elapsed_ms: 0,
      live_tok_per_sec: null,
      tool_receipts: [approvalReceipt],
      status: 'streaming' as const,
      error: null,
    }

    const queryOps: string[] = []
    const mockClient = {
      mode: 'demo',
      command: vi.fn(async () => ({
        op: 'tool_approval_resolved' as const,
        approval_id: 'appr-1',
        resolution: 'rejected' as const,
      })),
      query: vi.fn(async (req: QueryRequest) => {
        queryOps.push(req.op)
        if (req.op === 'load_session') {
          return { op: 'session_loaded' as const, snapshot: makeSnapshot('sess-appr', []) }
        }
        if (req.op === 'list_needs_you') {
          return { op: 'needs_you_list' as const, entries: [] }
        }
        throw new Error(`unexpected query ${req.op}`)
      }),
    } as unknown as HexClient

    useAppStore.setState({
      client: mockClient,
      sessions: [makeSessionSummary({ session_id: 'sess-appr', is_running: true })],
      liveTurns: { 'sess-appr': liveSlot },
      liveTurnsBySession: { 'sess-appr': { 'turn-appr-1': liveSlot } },
    })

    const outcome = await useAppStore.getState().resolveToolApproval({
      sessionId: 'sess-appr',
      approvalId: 'appr-1',
      resolution: 'rejected',
      requiresHostReceipt: false,
    })
    expect(outcome).toBe('resolved')

    // Both maps updated optimistically
    const stAfter = useAppStore.getState()
    expect(stAfter.liveTurns['sess-appr']?.tool_receipts[0].status).toBe('failed')
    expect(stAfter.liveTurnsBySession['sess-appr']?.['turn-appr-1']?.tool_receipts[0].status).toBe('failed')
    const rPrimary = stAfter.liveTurns['sess-appr']?.tool_receipts[0].payload
    const rBySess = stAfter.liveTurnsBySession['sess-appr']?.['turn-appr-1']?.tool_receipts[0].payload
    expect(rPrimary?.kind === 'approval' && rPrimary.resolution).toBe('rejected')
    expect(rBySess?.kind === 'approval' && rBySess.resolution).toBe('rejected')

    // Subsequent coalesced text_delta MUST NOT revert the decided card back to running!
    useAppStore.getState().applyStreamDelta({
      kind: 'text_delta',
      session_id: 'sess-appr',
      turn_id: 'turn-appr-1',
      bot_id: 'bot-1',
      attempt_epoch: 1,
      seq: 2,
      delta: 'Continuing after decline.',
    })
    const stAfterDelta = useAppStore.getState()
    expect(stAfterDelta.liveTurns['sess-appr']?.tool_receipts[0].status).toBe('failed')
    expect(stAfterDelta.liveTurnsBySession['sess-appr']?.['turn-appr-1']?.tool_receipts[0].status).toBe('failed')
    const pAfterDelta = stAfterDelta.liveTurns['sess-appr']?.tool_receipts[0].payload
    expect(pAfterDelta?.kind === 'approval' && pAfterDelta.resolution).toBe('rejected')

    // INV-V411-SEC5-06: Stale errors auto-trigger BOTH refreshNeedsYou(null) and refreshSessionSnapshot(sessionId)
    for (const staleCode of ['unauthorized', 'not_found', 'stale_attempt_epoch', 'conflict'] as const) {
      useAppStore.getState().clearInFlightSessionRefreshes()
      queryOps.length = 0
      const failingClient = {
        mode: 'demo',
        command: vi.fn(async () => {
          throw new ProtocolErrorException({
            code: staleCode,
            message: `approval ${staleCode}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }),
        query: vi.fn(async (req: QueryRequest) => {
          queryOps.push(req.op)
          if (req.op === 'load_session') {
            return { op: 'session_loaded' as const, snapshot: makeSnapshot('sess-appr', []) }
          }
          if (req.op === 'list_needs_you') {
            return { op: 'needs_you_list' as const, entries: [] }
          }
          throw new Error(`unexpected ${req.op}`)
        }),
      } as unknown as HexClient
      useAppStore.setState({ client: failingClient })

      const res = await useAppStore.getState().resolveToolApproval({
        sessionId: 'sess-appr',
        approvalId: 'appr-stale',
        resolution: 'rejected',
        requiresHostReceipt: false,
      })
      expect(res).toBe('failed')
      for (let i = 0; i < 6; i += 1) await Promise.resolve()
      expect(queryOps, `staleCode=${staleCode}`).toContain('list_needs_you')
      expect(queryOps, `staleCode=${staleCode}`).toContain('load_session')
    }
  })
})

describe('V411 §9 (INV-V411-SEC9-10) + §4 + §2: AskWizard SystemNotice localization, worktreePolicyHint, and shadow-diff- edit icon', () => {
  it('localizes Ask wizard answered SystemNotice across all 7 locales with 0 English/UUID/FORBIDDEN_RE leaks and verifies 3,205-key symmetry', async () => {
    const rawNotice = 'Ask wizard 0195f1a2-3b4c-7d8e-9f0a-1b2c3d4e5f6a answered'
    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3236)

    for (const [locale, data] of Object.entries(ALL_LOCALES) as Array<[LocaleCode, typeof enLocale]>) {
      const flat = flattenKeys(data)
      expect(Object.keys(flat).sort(), `${locale} key parity`).toEqual(enKeys)

      for (const key of ['chat.systemNoticeAskWizardAnswered', 'git.worktreePolicyHint'] as const) {
        const val = flat[key]
        expect(val, `${locale}.${key}`).toBeTruthy()
        expect(FORBIDDEN_RE.test(val), `${locale}.${key} FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.includes(locale)) {
          expect(CJK_RE.test(val), `${locale}.${key} CJK leak: ${val}`).toBe(false)
        }
      }

      await i18n.changeLanguage(locale)
      const localized = localizeSystemNoticeMessage(rawNotice)
      expect(localized).toBe(flat['chat.systemNoticeAskWizardAnswered'])
      expect(UUID_RE.test(localized), `${locale} UUID leak`).toBe(false)
      expect(localized.toLowerCase()).not.toContain('ask wizard')
      if (locale !== 'en') {
        expect(localized).not.toBe(enFlat['chat.systemNoticeAskWizardAnswered'])
      }
    }
  })

  it('renders WorktreeGitHubPanel policy hint (~/.hexagon-worktrees) and selects edit icon for shadow-diff- receipts', async () => {
    await i18n.changeLanguage('en')
    const scopeId = 'git-policy-scope'
    const mockClient = {
      mode: 'demo',
      query: vi.fn(async (req: QueryRequest) => {
        if (req.op === 'list_worktrees') {
          return { op: 'worktree_list' as const, workspace_scope_id: scopeId, worktrees: [] }
        }
        if (req.op === 'resolve_workspace_git_remote') {
          return { op: 'workspace_git_remote' as const, workspace_scope_id: scopeId, remote: null }
        }
        if (req.op === 'get_git_working_status') {
          return {
            op: 'git_working_status' as const,
            status: {
              workspace_scope_id: scopeId,
              branch: 'main',
              head_oid: 'abc1234',
              upstream: null,
              ahead: 0,
              behind: 0,
              detached: false,
              merging: false,
              rebasing: false,
              staged: [],
              unstaged: [],
              untracked: [],
              conflicted: [],
              truncated: false,
            },
          }
        }
        if (req.op === 'get_git_commit_log') {
          return { op: 'git_commit_log' as const, workspace_scope_id: scopeId, commits: [], next_cursor: null, has_more: false }
        }
        if (req.op === 'list_git_branches') {
          return { op: 'git_branch_list' as const, workspace_scope_id: scopeId, branches: [], truncated: false }
        }
        if (req.op === 'list_git_stashes') {
          return { op: 'git_stash_list' as const, workspace_scope_id: scopeId, stashes: [] }
        }
        throw new Error(`unexpected ${req.op}`)
      }),
    } as unknown as HexClient
    useAppStore.setState({
      client: mockClient,
      worktreesByScope: { [scopeId]: [] },
    })

    const panelEl = await mountNode(
      <WorktreeGitHubPanel workspace={makeGitScope(scopeId, 'coast-git')} />,
    )
    const hintEl = panelEl.querySelector('[data-worktree-policy-hint]')
    expect(hintEl).not.toBeNull()
    expect(hintEl?.textContent).toContain('~/.hexagon-worktrees')
    expect(hintEl?.textContent).toContain('Add Project')

    // §2: shadow-diff- receipt renders 'edit' icon instead of 'terminal'
    const shadowReceipt: ToolReceiptSummary = {
      call_id: 'shadow-diff-turn-42',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Modified build/artifact.log',
      affected_target: 'build/artifact.log',
      digest: null,
      payload: null,
    }
    const genericReceipt: ToolReceiptSummary = {
      call_id: 'call-generic-1',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'committed',
      summary: 'Ran make test',
      affected_target: 'make test',
      digest: null,
      payload: null,
    }
    const receiptEl = await mountNode(
      <div>
        <RichToolReceiptCard receipt={shadowReceipt} turnId="turn-42" sessionId="sess-1" />
        <RichToolReceiptCard receipt={genericReceipt} turnId="turn-42" sessionId="sess-1" />
      </div>,
    )
    expect(
      receiptEl.querySelector('[data-tool-call-id="shadow-diff-turn-42"]')?.getAttribute('data-tool-header-icon'),
    ).toBe('edit')
    expect(
      receiptEl.querySelector('[data-tool-call-id="call-generic-1"]')?.getAttribute('data-tool-header-icon'),
    ).toBe('terminal')
  })
})
