// Extracted Worktree, GitHub, Browser & CUA handlers for DemoTransport (D1 slimming, <= 580L).
// Zero hardcoded organization names; surfaces CheckRunConclusion on GitHub CI runs.
import {
  MAX_BROWSER_FRAME_CHUNK_BYTES,
  type BrowserAnnotationDraft, type BrowserConsoleEntry, type BrowserFrameSummary,
  type BrowserNetworkEntry, type BrowserSessionLifecycleState, type BrowserViewport,
  type CommandRequest, type CommandResponse, type CuaEmergencyStopAck, type CuaRunSnapshot,
  type GitHubSummaryPage, type HookApprovalRequestSummary, type ProtocolError,
  type QueryRequest, type QueryResponse, type SafeU64, type SessionId, type StreamPayload,
  type StreamTopic, type WorkspaceScope, type WorktreeSummary,
} from '@hexagon/protocol-ts'
import {
  browserPhysicalPixels,
  DEFAULT_BROWSER_VIEWPORT,
  MAX_BROWSER_PHYSICAL_PIXELS,
} from '@/lib/browserViewport'
import { ProtocolErrorException } from './client'

export interface DemoBrowserSessionState {
  session_id: SessionId; state: BrowserSessionLifecycleState; url: string
  history: string[]; historyIdx: number; viewport: BrowserViewport
  targetGen: number; docEpoch: number; frameSeq: number
  latestFrame: BrowserFrameSummary | null
  consoleEntries: BrowserConsoleEntry[]; networkEntries: BrowserNetworkEntry[]
}

export const DEMO_DEFAULT_BROWSER_URL = 'http://localhost:1420/demo-app'
export const DEMO_DEFAULT_VIEWPORT: BrowserViewport = { ...DEFAULT_BROWSER_VIEWPORT }

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff
  for (let i = 0; i < bytes.length; i += 1) {
    c ^= bytes[i]
    for (let k = 0; k < 8; k += 1) c = (c >>> 1) ^ (0xedb88320 & -(c & 1))
  }
  return (c ^ 0xffffffff) >>> 0
}

function makePngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length)
  const view = new DataView(out.buffer)
  view.setUint32(0, data.length, false)
  for (let i = 0; i < 4; i += 1) out[4 + i] = type.charCodeAt(i)
  out.set(data, 8)
  view.setUint32(8 + data.length, crc32(out.subarray(4, 8 + data.length)), false)
  return out
}

function buildDemoMultiChunkPng(): Uint8Array {
  const sig = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
  const ihdr = makePngChunk('IHDR', new Uint8Array([0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]))
  const idat = makePngChunk('IDAT', new Uint8Array([0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff]))
  const textPayload = new Uint8Array(36_000)
  const prefix = 'Comment\0Hexagon Demo Frame '
  for (let i = 0; i < prefix.length; i += 1) textPayload[i] = prefix.charCodeAt(i)
  textPayload.fill(0x2e, prefix.length)
  const textChunk = makePngChunk('tEXt', textPayload)
  const iend = makePngChunk('IEND', new Uint8Array(0))
  const png = new Uint8Array(sig.length + ihdr.length + idat.length + textChunk.length + iend.length)
  let offset = 0
  for (const part of [sig, ihdr, idat, textChunk, iend]) {
    png.set(part, offset)
    offset += part.length
  }
  return png
}

export const DEMO_FRAME_PNG_BYTES = buildDemoMultiChunkPng()

const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

export function demoBytesToBase64(bytes: Uint8Array): string {
  if (typeof btoa === 'function') {
    let bin = ''
    const step = 0x4000
    for (let i = 0; i < bytes.length; i += step) {
      bin += String.fromCharCode(...bytes.subarray(i, Math.min(bytes.length, i + step)))
    }
    return btoa(bin)
  }
  let out = ''
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i]
    const b1 = i + 1 < bytes.length ? bytes[i + 1] : 0
    const b2 = i + 2 < bytes.length ? bytes[i + 2] : 0
    const triple = (b0 << 16) | (b1 << 8) | b2
    out += BASE64_ALPHABET[(triple >> 18) & 0x3f]
    out += BASE64_ALPHABET[(triple >> 12) & 0x3f]
    out += i + 1 < bytes.length ? BASE64_ALPHABET[(triple >> 6) & 0x3f] : '='
    out += i + 2 < bytes.length ? BASE64_ALPHABET[triple & 0x3f] : '='
  }
  return out
}

export function extractSafeOrigin(url: string): string {
  try {
    const parsed = new URL(url)
    return `${parsed.protocol}//${parsed.host}`
  } catch {
    return 'http://localhost:1420'
  }
}

export interface DemoWorktreeBrowserContext {
  browserSessions: Map<SessionId, DemoBrowserSessionState>
  worktrees: WorktreeSummary[]
  setWorktrees: (next: WorktreeSummary[]) => void
  hookPlans: Map<string, HookApprovalRequestSummary>
  boundWorkspaces: Extract<WorkspaceScope, { kind: 'git_repo' } | { kind: 'directory' }>[]
  githubSummaryOverride: Partial<GitHubSummaryPage> | null
  getCuaRun: () => CuaRunSnapshot | null
  setCuaRun: (next: CuaRunSnapshot | null) => void
  rejectEmergencyStop: ProtocolError | null
  emergencyStopAckOverride: Partial<CuaEmergencyStopAck> | null
  nextId: (prefix: string) => string
  nowMs: () => SafeU64
  emit: (match: (t: StreamTopic) => boolean, payload: StreamPayload) => void
}

export function ensureDemoBrowserSession(
  ctx: DemoWorktreeBrowserContext,
  sessionId: SessionId,
  viewport?: BrowserViewport | null,
): DemoBrowserSessionState {
  const existing = ctx.browserSessions.get(sessionId)
  if (existing) return existing
  const ts = ctx.nowMs()
  const created: DemoBrowserSessionState = {
    session_id: sessionId, state: 'closed', url: DEMO_DEFAULT_BROWSER_URL,
    history: [DEMO_DEFAULT_BROWSER_URL], historyIdx: 0,
    viewport: viewport ? { ...viewport } : { ...DEMO_DEFAULT_VIEWPORT },
    targetGen: 1, docEpoch: 1, frameSeq: 1, latestFrame: null,
    consoleEntries: [
      { trust: 'untrusted_web_content', level: 'error', text: 'TypeError: Cannot read properties of undefined (reading "discountCents") at checkout.ts:84', source: 'console_api', category: null, timestamp_ms: ts - 5000 },
      { trust: 'untrusted_web_content', level: 'warn', text: 'Form submission blocked: invalid coupon payload', source: 'browser_log', category: 'validation', timestamp_ms: ts - 2000 },
    ],
    networkEntries: [
      { trust: 'untrusted_web_content', request_id: 'r1', method: 'POST', origin: 'http://localhost:1420', status: 422, mime: 'application/json', elapsed_ms: 148, failed_error: null },
      { trust: 'untrusted_web_content', request_id: 'r2', method: 'GET', origin: 'http://localhost:1420', status: 200, mime: 'application/json', elapsed_ms: 42, failed_error: null },
    ],
  }
  ctx.browserSessions.set(sessionId, created)
  return created
}

export function buildDemoBrowserFrame(bs: DemoBrowserSessionState, ts: SafeU64): BrowserFrameSummary {
  const frame: BrowserFrameSummary = {
    frame_id: {
      session_id: bs.session_id,
      target_generation: bs.targetGen,
      document_epoch: bs.docEpoch,
      sequence: bs.frameSeq,
    },
    viewport: { ...bs.viewport },
    viewport_box: { x: 0, y: 0, width: bs.viewport.width, height: bs.viewport.height },
    origin: extractSafeOrigin(bs.url),
    png_byte_len: DEMO_FRAME_PNG_BYTES.byteLength,
    captured_at_ms: ts,
  }
  bs.latestFrame = frame
  return frame
}

export function handleDemoWorktreeBrowserQuery(
  ctx: DemoWorktreeBrowserContext,
  req: QueryRequest,
): QueryResponse | null {
  switch (req.op) {
    case 'get_browser_frame_summary': {
      const bs = ctx.browserSessions.get(req.session_id)
      return {
        op: 'browser_frame_summary',
        session_id: req.session_id,
        state: bs?.state ?? 'closed',
        frame: bs?.latestFrame ? { ...bs.latestFrame } : null,
      }
    }

    case 'read_browser_frame_chunk': {
      const bs = ctx.browserSessions.get(req.session_id)
      if (!bs || bs.state !== 'ready' || !bs.latestFrame || bs.latestFrame.frame_id.sequence !== req.sequence) {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: 'Browser frame sequence not found',
          retryable: false,
          recovery_action: { kind: 'retry' },
        })
      }
      const totalBytes = DEMO_FRAME_PNG_BYTES.byteLength
      const maxBytes = Math.min(req.max_bytes, MAX_BROWSER_FRAME_CHUNK_BYTES)
      if (maxBytes <= 0 || req.offset < 0 || req.offset >= totalBytes) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: 'Invalid browser frame chunk offset or max_bytes',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      const end = Math.min(totalBytes, req.offset + maxBytes)
      const done = end >= totalBytes
      return {
        op: 'browser_frame_chunk',
        session_id: req.session_id,
        sequence: req.sequence,
        mime_type: 'image/png',
        total_bytes: totalBytes,
        offset: req.offset,
        data_base64: demoBytesToBase64(DEMO_FRAME_PNG_BYTES.subarray(req.offset, end)),
        next_offset: done ? null : end,
        done,
      }
    }

    case 'get_browser_diagnostics': {
      const bs = ensureDemoBrowserSession(ctx, req.session_id)
      const limit = req.limit ?? 128
      return {
        op: 'browser_diagnostics',
        diagnostics: {
          session_id: req.session_id,
          console: bs.consoleEntries.slice(-limit).map((c) => ({ ...c })),
          network: bs.networkEntries.slice(-limit).map((n) => ({ ...n })),
          console_capacity: 128,
          network_capacity: 128,
        },
      }
    }

    case 'list_worktrees': {
      let matching = ctx.worktrees.filter((w) => w.workspace_scope_id === req.workspace_scope_id)
      if (matching.length === 0) {
        const ws = ctx.boundWorkspaces.find((b) => b.scope_id === req.workspace_scope_id)
        if (ws && ws.kind === 'git_repo') {
          const seeded: WorktreeSummary = {
            is_main: true,
            is_current: true,
            is_bound: true,
            worktree_id: `wt-shared-${req.workspace_scope_id.slice(0, 12)}`,
            workspace_scope_id: req.workspace_scope_id,
            kind: 'shared_checkout',
            branch_name: ws.branch ?? 'main',
            head_oid: '0ff1b21',
            display_label: `${ws.display_name} (${ws.branch ?? 'main'})`,
            lifecycle: { kind: 'active' },
            active_turn_count: 0,
            destructive_git_blocked: false,
            active_leases: [],
            account_scope: { host: 'github.com', account_id: 'demo-org' },
          }
          ctx.worktrees.push(seeded)
          matching = [seeded]
        }
      }
      return { op: 'worktree_list', workspace_scope_id: req.workspace_scope_id, worktrees: matching.map((w) => ({ ...w })) }
    }

    case 'fetch_git_hub_summary': {
      const ts = ctx.nowMs()
      const base: GitHubSummaryPage = {
        account_scope: req.account_scope,
        repository: req.repository,
        etag_cache_hit: true,
        not_modified_304: true,
        quota: {
          limit: 5000, remaining: 4620, remaining_percent: 92.4, reserve_ratio_bps: 1000,
          background_poll_allowed: true, reset_at_ms: ts + 3_600_000, updated_at_ms: ts,
        },
        pull_requests: [
          { number: 142, title: 'Wave 2A built-in annotation browser & PTY drawer', state: 'open', draft: false, head_ref: 'feat/w2a-browser', base_ref: 'main', author_login: 'hexagon-dev', updated_at_ms: ts - 600_000 },
          { number: 139, title: 'Centralized MCP scale-to-zero multiplexer', state: 'open', draft: true, head_ref: 'feat/mcp-mux', base_ref: 'main', author_login: 'hexagon-dev', updated_at_ms: ts - 3_600_000 },
        ],
        issues: [
          { number: 88, title: 'Verify TOCTOU hook verification digest preview', state: 'open', author_login: 'qa-lead', labels: ['security', 'scm'], updated_at_ms: ts - 7_200_000 },
        ],
        check_runs: [
          { run_id: 9001, pipeline_id: 'ci-main', trigger_event: 'pull_request', check_name: 'vitest / ui-gates', attempt: 1, started_at_ms: ts - 180_000, status: 'completed', conclusion: 'success' },
          { run_id: 9002, pipeline_id: 'ci-main', trigger_event: 'pull_request', check_name: 'cargo / workspace-check', attempt: 1, started_at_ms: ts - 90_000, status: 'in_progress', conclusion: null },
        ],
        has_next_page: false,
        ...(ctx.githubSummaryOverride ?? {}),
      }
      return { op: 'git_hub_summary', summary: base }
    }

    default:
      return null
  }
}

export function handleDemoWorktreeBrowserCommand(
  ctx: DemoWorktreeBrowserContext,
  req: CommandRequest,
  ts: SafeU64,
): CommandResponse | null {
  switch (req.op) {
    case 'emergency_stop_cua': {
      if (ctx.rejectEmergencyStop) throw new ProtocolErrorException(ctx.rejectEmergencyStop)
      const ov = ctx.emergencyStopAckOverride
      const cuaRun = ctx.getCuaRun()
      const outcome = ov?.outcome ?? 'stopped'
      const scope = ov?.scope ?? (req.session_id ? 'session_only' : 'local_cua_and_browser_write_leases')
      if (outcome === 'rejected') {
        return {
          op: 'cua_emergency_stopped',
          ack: {
            session_id: ov?.session_id ?? req.session_id ?? cuaRun?.session_id ?? null,
            cua_run_id: ov?.cua_run_id ?? cuaRun?.cua_run_id ?? null,
            outcome: 'rejected', scope,
            affected_run_count: ov?.affected_run_count ?? 0,
            frozen_within_ms: ov?.frozen_within_ms ?? 0,
            state: ov?.state ?? cuaRun?.state ?? 'idle',
            cleanup: ov?.cleanup ?? 'unknown',
            reason: ov?.reason ?? 'Emergency stop rejected by daemon policy',
          },
        }
      }
      if (outcome === 'draining' || outcome === 'quarantined') {
        return {
          op: 'cua_emergency_stopped',
          ack: {
            session_id: ov?.session_id ?? req.session_id ?? cuaRun?.session_id ?? null,
            cua_run_id: ov?.cua_run_id ?? cuaRun?.cua_run_id ?? null,
            outcome, scope,
            affected_run_count: ov?.affected_run_count ?? (cuaRun ? 1 : 0),
            frozen_within_ms: ov?.frozen_within_ms ?? 42,
            state: ov?.state ?? cuaRun?.state ?? 'running_background',
            cleanup: ov?.cleanup ?? (outcome === 'quarantined' ? 'partial' : 'unknown'),
            reason: ov?.reason ?? (outcome === 'quarantined' ? 'Partial cleanup detected — quarantined for manual verification' : 'Draining active CUA write leases'),
          },
        }
      }
      const nextState = ov?.state ?? 'paused_for_decision'
      let updatedRun = cuaRun
      if (cuaRun) {
        updatedRun = {
          ...cuaRun, state: nextState,
          status_summary: 'Frozen by emergency stop — awaiting decision',
          decision_prompt: nextState === 'paused_for_decision' ? 'Resume, take over manually, or terminate this CUA task.' : null,
          updated_at_ms: ts,
        }
        ctx.setCuaRun(updatedRun)
      }
      return {
        op: 'cua_emergency_stopped',
        ack: {
          session_id: ov?.session_id ?? req.session_id ?? updatedRun?.session_id ?? null,
          cua_run_id: ov?.cua_run_id ?? updatedRun?.cua_run_id ?? null,
          outcome: 'stopped', scope,
          affected_run_count: ov?.affected_run_count ?? (updatedRun ? 1 : 0),
          frozen_within_ms: ov?.frozen_within_ms ?? 42,
          state: updatedRun?.state ?? nextState,
          cleanup: ov?.cleanup ?? 'confirmed',
          reason: ov?.reason ?? null,
        },
      }
    }

    case 'control_cua_run': {
      const cuaRun = ctx.getCuaRun()
      if (!cuaRun || cuaRun.cua_run_id !== req.cua_run_id) {
        throw new ProtocolErrorException({ code: 'not_found', message: `CUA run ${req.cua_run_id} not found`, retryable: false, recovery_action: { kind: 'none' } })
      }
      const nextState = req.action === 'resume' || req.action === 'hand_back_to_agent' ? 'running_background' : req.action === 'take_over' ? 'human_takeover' : 'aborted'
      const updated: CuaRunSnapshot = {
        ...cuaRun, state: nextState,
        status_summary: nextState === 'running_background' ? 'Running non-preemptively in background' : nextState === 'human_takeover' ? 'Human takeover active — Agent paused' : 'CUA run terminated by user',
        decision_prompt: null, updated_at_ms: ts,
      }
      ctx.setCuaRun(updated)
      return { op: 'cua_control_ack', snapshot: updated }
    }

    case 'ack_cua_shortcut_ready':
      return { op: 'cua_shortcut_acked', instance_epoch: req.instance_epoch, request_id: req.request_id, registered: req.registered }

    case 'open_browser_session': {
      if (req.viewport && browserPhysicalPixels(req.viewport) > MAX_BROWSER_PHYSICAL_PIXELS) {
        throw new ProtocolErrorException({ code: 'validation_failed', message: 'Browser viewport exceeds 4,000,000 physical pixel limit', retryable: false, recovery_action: { kind: 'none' } })
      }
      const bs = ensureDemoBrowserSession(ctx, req.session_id, req.viewport)
      if (req.viewport) bs.viewport = { ...req.viewport }
      bs.state = 'ready'
      bs.frameSeq += 1
      const frame = buildDemoBrowserFrame(bs, ts)
      ctx.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
        channel: 'browser_status',
        event: { session_id: req.session_id, state: 'ready', latest_frame: frame, cleanup: null, reason: null, updated_at_ms: ts },
      })
      return { op: 'browser_session_opened', session_id: req.session_id, state: 'ready', viewport: { ...bs.viewport } }
    }

    case 'close_browser_session': {
      const bs = ctx.browserSessions.get(req.session_id)
      if (bs) { bs.state = 'closed'; bs.latestFrame = null }
      ctx.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
        channel: 'browser_status',
        event: { session_id: req.session_id, state: 'closed', latest_frame: null, cleanup: 'confirmed', reason: null, updated_at_ms: ts },
      })
      return { op: 'browser_session_closed', session_id: req.session_id, state: 'closed', cleanup: 'confirmed' }
    }

    case 'navigate_browser': {
      const bs = ensureDemoBrowserSession(ctx, req.session_id)
      bs.state = 'ready'
      if (req.action.kind === 'navigate') {
        const nextUrl = req.action.url.trim() || DEMO_DEFAULT_BROWSER_URL
        bs.history = [...bs.history.slice(0, bs.historyIdx + 1), nextUrl]
        bs.historyIdx = bs.history.length - 1
        bs.url = nextUrl
        bs.docEpoch += 1
      } else if (req.action.kind === 'back' && bs.historyIdx > 0) {
        bs.historyIdx -= 1; bs.url = bs.history[bs.historyIdx]; bs.docEpoch += 1
      } else if (req.action.kind === 'forward' && bs.historyIdx < bs.history.length - 1) {
        bs.historyIdx += 1; bs.url = bs.history[bs.historyIdx]; bs.docEpoch += 1
      } else if (req.action.kind === 'reload') {
        bs.docEpoch += 1
      } else if (req.action.kind === 'set_viewport') {
        if (browserPhysicalPixels(req.action.viewport) > MAX_BROWSER_PHYSICAL_PIXELS) {
          throw new ProtocolErrorException({ code: 'validation_failed', message: 'Browser viewport exceeds 4,000,000 physical pixel limit', retryable: false, recovery_action: { kind: 'none' } })
        }
        bs.viewport = { ...req.action.viewport }
      }
      bs.frameSeq += 1
      const frame = buildDemoBrowserFrame(bs, ts)
      ctx.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
        channel: 'browser_status',
        event: { session_id: req.session_id, state: 'ready', latest_frame: frame, cleanup: null, reason: null, updated_at_ms: ts },
      })
      return { op: 'browser_navigated', session_id: req.session_id, viewport: { ...bs.viewport }, outcome_unknown: false }
    }

    case 'capture_browser_frame': {
      const bs = ensureDemoBrowserSession(ctx, req.session_id)
      bs.state = 'ready'; bs.frameSeq += 1
      const frame = buildDemoBrowserFrame(bs, ts)
      ctx.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
        channel: 'browser_status',
        event: { session_id: req.session_id, state: 'ready', latest_frame: frame, cleanup: null, reason: null, updated_at_ms: ts },
      })
      return { op: 'browser_frame_captured', frame }
    }

    case 'annotate_browser_element': {
      const bs = ensureDemoBrowserSession(ctx, req.session_id)
      const px = Math.floor(req.point.x ?? 64)
      const py = Math.floor(req.point.y ?? 120)
      const matched =
        py < 105
          ? { tag: 'input', role: 'textbox', name: 'Receipt Email Field', selector: 'input#billing-email', snippet: '<input id="billing-email" type="email" aria-invalid="true" />', bbox: { x: 48, y: 64, width: 260, height: 34 } }
          : py < 170
            ? { tag: 'button', role: 'button', name: 'Primary Checkout CTA', selector: 'button[data-testid="checkout-submit"]', snippet: '<button data-testid="checkout-submit" class="btn-primary">Pay $42.00</button>', bbox: { x: 48, y: 120, width: 180, height: 38 } }
            : { tag: 'div', role: 'alert', name: 'Payment Validation Alert', selector: 'div[role="alert"].checkout-err', snippet: '<div role="alert" class="checkout-err">HTTP 422: coupon code expired</div>', bbox: { x: 48, y: 184, width: 320, height: 42 } }
      const draft: BrowserAnnotationDraft = {
        trust: 'untrusted_web_content',
        annotation: {
          trust: 'untrusted_web_content', url: bs.url, css_selector: matched.selector, fallback_locator: matched.name,
          dom_snippet: matched.snippet, bbox: matched.bbox, viewport_dpr: bs.viewport.dpr_milli / 1000,
          cropped_png_ref: null, user_note: req.user_note.trim() || matched.name,
          document_epoch: req.frame_id.document_epoch, frame_seq: req.frame_id.sequence,
        },
        frame_id: req.frame_id, timestamp_ms: ts, page_x: px, page_y: py, tag: matched.tag,
        attributes: [{ name: 'role', value: matched.role }, { name: 'data-origin', value: extractSafeOrigin(bs.url) }],
        role: matched.role, name: matched.name, requires_human_confirmation: true,
      }
      return { op: 'browser_element_annotated', draft }
    }

    case 'dispatch_browser_input': {
      const bs = ensureDemoBrowserSession(ctx, req.session_id)
      bs.frameSeq += 1
      const frame = buildDemoBrowserFrame(bs, ts)
      ctx.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
        channel: 'browser_status',
        event: { session_id: req.session_id, state: 'ready', latest_frame: frame, cleanup: null, reason: null, updated_at_ms: ts },
      })
      return { op: 'browser_input_dispatched', session_id: req.session_id, frame_id: req.action.frame_id, dispatched: true, outcome_unknown: false }
    }

    case 'create_managed_worktree': {
      const branch = req.branch_name.trim()
      if (!branch) throw new ProtocolErrorException({ code: 'validation_failed', message: 'Branch name cannot be empty', retryable: false, recovery_action: { kind: 'none' } })
      const wt: WorktreeSummary = {
        is_main: false,
        is_current: false,
        is_bound: false,
        worktree_id: ctx.nextId('wt'), workspace_scope_id: req.workspace_scope_id, kind: 'managed_worktree',
        branch_name: branch, head_oid: '0ff1b21', display_label: `worktree · ${branch}`,
        lifecycle: { kind: 'active' }, active_turn_count: 0, destructive_git_blocked: false, active_leases: [],
        account_scope: req.account_scope ?? { host: 'github.com', account_id: 'demo-org' },
      }
      ctx.worktrees.push(wt)
      return { op: 'worktree_created', worktree: { ...wt } }
    }

    case 'switch_worktree_branch': {
      const wt = ctx.worktrees.find((w) => w.worktree_id === req.worktree_id)
      if (!wt) throw new ProtocolErrorException({ code: 'not_found', message: `Worktree ${req.worktree_id} not found`, retryable: false, recovery_action: { kind: 'none' } })
      if (wt.destructive_git_blocked || wt.active_turn_count > 0) {
        throw new ProtocolErrorException({ code: 'conflict', message: 'Cannot switch branch while an active turn holds this worktree', retryable: true, recovery_action: { kind: 'retry' } })
      }
      wt.branch_name = req.branch_name.trim() || wt.branch_name
      wt.display_label = wt.kind === 'shared_checkout' ? `hexagon-app (${wt.branch_name})` : `worktree · ${wt.branch_name}`
      return { op: 'worktree_switched', worktree: { ...wt } }
    }

    case 'select_active_worktree': {
      const wt = ctx.worktrees.find(
        (w) => w.workspace_scope_id === req.workspace_scope_id && w.worktree_id === req.worktree_id,
      )
      if (!wt) {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: `Worktree ${req.worktree_id} not found`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      const isBound = wt.is_bound != null ? Boolean(wt.is_bound) : wt.kind === 'shared_checkout'
      if (!isBound) {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Worktree folder must be bound before switching',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      const scopeBusy =
        wt.destructive_git_blocked ||
        wt.active_turn_count > 0 ||
        ctx.worktrees.some(
          (w) =>
            w.workspace_scope_id === req.workspace_scope_id &&
            Boolean(w.is_current) &&
            (w.destructive_git_blocked || w.active_turn_count > 0),
        )
      if (scopeBusy) {
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'Cannot switch active worktree while an active turn is running',
          retryable: true,
          recovery_action: { kind: 'retry' },
        })
      }
      for (const candidate of ctx.worktrees) {
        if (candidate.workspace_scope_id === req.workspace_scope_id) {
          candidate.is_current = candidate.worktree_id === wt.worktree_id
        }
      }
      return {
        op: 'active_worktree_selected',
        workspace_scope_id: req.workspace_scope_id,
        worktree: { ...wt, is_current: true, is_bound: true },
      }
    }

    case 'reclaim_managed_worktree': {
      const wt = ctx.worktrees.find((w) => w.worktree_id === req.worktree_id)
      if (!wt) throw new ProtocolErrorException({ code: 'not_found', message: `Worktree ${req.worktree_id} not found`, retryable: false, recovery_action: { kind: 'none' } })
      if (wt.kind === 'shared_checkout') return { op: 'worktree_reclaimed', worktree_id: wt.worktree_id, outcome: { kind: 'rejected_shared_checkout' } }
      if (wt.active_turn_count > 0 || wt.destructive_git_blocked) {
        return { op: 'worktree_reclaimed', worktree_id: wt.worktree_id, outcome: { kind: 'rejected_active_turns', active_turns: Math.max(1, wt.active_turn_count) } }
      }
      if (req.stage === 'begin_quiesce') {
        if (wt.lifecycle.kind !== 'active') throw new ProtocolErrorException({ code: 'conflict', message: `Worktree ${wt.worktree_id} must be active before begin_quiesce (current: ${wt.lifecycle.kind})`, retryable: false, recovery_action: { kind: 'none' } })
        wt.lifecycle = { kind: 'quiescing' }
      } else if (req.stage === 'abort_quiesce') {
        if (wt.lifecycle.kind !== 'quiescing') throw new ProtocolErrorException({ code: 'conflict', message: `Worktree ${wt.worktree_id} must be quiescing before abort_quiesce (current: ${wt.lifecycle.kind})`, retryable: false, recovery_action: { kind: 'none' } })
        wt.lifecycle = { kind: 'active' }
      } else if (req.stage === 'tombstone_to_trash') {
        if (wt.lifecycle.kind !== 'quiescing') throw new ProtocolErrorException({ code: 'conflict', message: `Worktree ${wt.worktree_id} must be quiescing before tombstone_to_trash (current: ${wt.lifecycle.kind})`, retryable: false, recovery_action: { kind: 'none' } })
        wt.lifecycle = { kind: 'tombstoned_in_trash', tombstoned_at_ms: ts }
      } else {
        if (wt.lifecycle.kind !== 'tombstoned_in_trash' && wt.lifecycle.kind !== 'reaped') {
          throw new ProtocolErrorException({ code: 'conflict', message: `Worktree ${wt.worktree_id} must be tombstoned_in_trash or reaped before complete_reap (current: ${wt.lifecycle.kind})`, retryable: false, recovery_action: { kind: 'none' } })
        }
        wt.lifecycle = { kind: 'reaped', reaped_at_ms: ts }
        ctx.setWorktrees(ctx.worktrees.filter((w) => w.worktree_id !== wt.worktree_id))
      }
      return { op: 'worktree_reclaimed', worktree_id: wt.worktree_id, outcome: { kind: 'transitioned', lifecycle: wt.lifecycle } }
    }

    case 'prepare_scm_hook_plan': {
      const wt = ctx.worktrees.find((w) => w.worktree_id === req.worktree_id)
      if (!wt) throw new ProtocolErrorException({ code: 'not_found', message: `Worktree ${req.worktree_id} not found`, retryable: false, recovery_action: { kind: 'none' } })
      const planId = ctx.nextId('hookplan')
      const isPush = req.action.kind === 'push'
      const plan: HookApprovalRequestSummary = {
        plan_id: planId, worktree_id: wt.worktree_id, action: req.action,
        combined_digest: '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08',
        hooks: [{
          kind: isPush ? 'pre_push' : 'worktree_setup',
          relative_label: isPush ? '.git/hooks/pre-push' : '.hexagon/worktree-setup.sh',
          preview_summary: isPush ? 'Runs pre-push validation checks on the repository before pushing commits' : 'Installs workspace dependencies inside the isolated worktree',
          identity: { device_id: 16777220, inode: 9842103, sha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855' },
        }],
        hooks_enabled_by_user: req.hooks_enabled_by_user, expires_at_ms: ts + 300_000,
      }
      ctx.hookPlans.set(planId, plan)
      return { op: 'scm_hook_plan_prepared', plan, requires_human_approval: req.hooks_enabled_by_user }
    }

    case 'execute_approved_scm_hook': {
      const plan = ctx.hookPlans.get(req.plan_id)
      if (!plan || plan.worktree_id !== req.worktree_id) return { op: 'scm_hook_executed', outcome: { kind: 'denied', reason: 'Hook plan expired or not found' } }
      if (!req.hooks_enabled_by_user) return { op: 'scm_hook_executed', outcome: { kind: 'executed_with_hooks_disabled' } }
      if (plan.combined_digest !== req.expected_combined_digest) {
        return { op: 'scm_hook_executed', outcome: { kind: 'rejected_toctou_mismatch', detail: 'Hook file digest changed before execution' } }
      }
      ctx.hookPlans.delete(req.plan_id)
      return { op: 'scm_hook_executed', outcome: { kind: 'executed_approved', plan_id: req.plan_id, combined_digest: req.expected_combined_digest } }
    }

    default:
      return null
  }
}
