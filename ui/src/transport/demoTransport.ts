// Deterministic in-memory DemoTransport for browser preview & Vitest behavioral tests.
// Exercises all Views 1-4 contracts directly against @hexagon/protocol-ts types.
import {
  assertSafeU64,
  MAX_BROWSER_FRAME_CHUNK_BYTES,
  MAX_SAFE_JS_INTEGER,
  MEMORY_UNDO_WINDOW_MS,
  MIN_SUPPORTED_PROTOCOL_VERSION,
  PROTOCOL_VERSION,
  type AgentBackendStatus,
  type AssemblyDraft,
  type BackendId,
  type BackendUpdateInfo,
  type BackendUpdatePlan,
  type Bot,
  type BotId,
  type BrowserAnnotationDraft,
  type BrowserConsoleEntry,
  type BrowserFrameSummary,
  type BrowserNetworkEntry,
  type BrowserSessionLifecycleState,
  type BrowserViewport,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type ConnectorAuthPlan,
  type ConnectorView,
  type CuaEmergencyStopAck,
  type CuaGlobalSnapshot,
  type CuaRunSnapshot,
  type DebugLogStatus,
  type FallbackChain,
  type GitHubSummaryPage,
  type Group,
  type HookApprovalRequestSummary,
  type KeepAwakeState,
  type LookAroundSuggestion,
  type McpServerSummary,
  type MemoryEntry,
  type MemoryId,
  type NeedsYouEntry,
  type PreparedServiceDraft,
  type ProjectEntry,
  type ProtocolError,
  type ProviderPresetView,
  type PtySessionId,
  type PtySessionSummary,
  type PtyStreamEvent,
  type QueryRequest,
  type QueryResponse,
  type QuotaWindow,
  type RecoveryCheckpointSummary,
  type RecoveryQueueSnapshot,
  type ResolvedModelSelection,
  type SafeU64,
  type ServiceDraftInput,
  type ServiceView,
  type SessionId,
  type SessionSummary,
  type SkillBindingSummary,
  type SkillManifestSummary,
  type StreamPayload,
  type StreamTopic,
  type SubscriptionId,
  type TimelineEntry,
  type TurnDiffSnapshot,
  type UpgradeStatusSnapshot,
  type UsageAttributionDimension,
  type UsageAttributionRow,
  type UsageExportFormat,
  type UsageMicroCardTick,
  type UsageReport,
  type UsageSeriesPoint,
  type UsageWindow,
  type WorkspaceScope,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import {
  DEMO_PROVIDER_PRESETS,
  demoSha256Hex,
  makeDemoBackendUpdates,
  makeDemoConnectors,
  makeDemoKeepAwake,
  makeDemoLookAroundSuggestions,
  makeDemoModelDescriptors,
  makeDemoNeedsYou,
  makeDemoProjects,
  makeDemoQuotaWindows,
  makeDemoServices,
  makeDemoTurnDiff,
  makeDemoWorkspaceFiles,
  type DemoWorkspaceFile,
} from './demoW3Seed'
import {
  browserPhysicalPixels,
  DEFAULT_BROWSER_VIEWPORT,
  MAX_BROWSER_PHYSICAL_PIXELS,
} from '@/lib/browserViewport'
import {
  makeDemoWorkspaceFromPath,
  type BoundWorkspaceScope,
} from '@/lib/workspaceScope'
import {
  ProtocolErrorException,
  type CliStatusResult,
  type ConfirmBackendUpdateArgs,
  type DesktopAttachmentBatch,
  type DesktopAttachmentsHandler,
  type DesktopFileActionArgs,
  type DesktopMediaBatchStartedEvent,
  type DesktopMediaBatchStartedHandler,
  type DesktopNavigateEvent,
  type DesktopNavigateHandler,
  type DesktopNotificationContext,
  type DesktopPickedAttachment,
  type HexClient,
  type HostCommandAckHandler,
  type HostErrorHandler,
  type PickWorkspaceResult,
  type ResyncNotice,
  type ResyncSnapshotHandler,
  type ShellPathStatus,
  type StreamHandlers,
  type StreamSubscriptionHandle,
  type SubscribeOptions,
  type SystemPermissionKind,
  type SystemPermissionRow,
  type WorkspaceBoundHandler,
} from './client'
import { DemoW3Controller } from './demoW3Handlers'
import { assertCommandChannelAllowed, normalizeCommandForWire } from './nativeCommandRouting'

interface DemoSubHandleState {
  currentId: SubscriptionId
  disposed: boolean
  sub: DemoSub | null
}

interface DemoSub {
  id: SubscriptionId
  topic: StreamTopic
  handlers: StreamHandlers
  lastSeq: SafeU64 | null
  handleState: DemoSubHandleState
}

export interface DemoTransportOptions {
  /** Delay between streamed delta chunks in ms (default 12ms; use 0 in tests). */
  streamDelayMs?: number
  /** When set, `emergency_stop_cua` rejects with this ProtocolError (tests fail-closed behavior). */
  rejectEmergencyStop?: ProtocolError | null
  /** Optional override for four-state CuaEmergencyStopAck testing/demo. */
  emergencyStopAckOverride?: Partial<CuaEmergencyStopAck> | null
  /** Initial active CUA snapshot (defaults to a running built-in browser CUA demo). */
  initialCua?: CuaRunSnapshot | null
  /** Initial D20 debug logging status override. */
  initialDebugLogStatus?: Partial<DebugLogStatus>
  /** Optional canned response for `pickAndBindWorkspace` in tests. */
  nextPickWorkspaceResult?: PickWorkspaceResult | null
  /** Optional ProtocolError to reject `guide_backend` in tests. */
  rejectGuideBackend?: ProtocolError | null
  /** Optional ProtocolError to reject `bind_backend_credential` in tests. */
  rejectBindCredential?: ProtocolError | null
  /** Initial D21 restart recovery checkpoints (strictly empty `[]` by default). */
  recoveryCheckpoints?: RecoveryCheckpointSummary[]
  /** Optional partial override for D21 upgrade status snapshot. */
  upgradeStatus?: Partial<UpgradeStatusSnapshot>
  /** Optional initial MCP server list override. */
  initialMcpServers?: McpServerSummary[]
  /** Optional initial worktree list override. */
  initialWorktrees?: WorktreeSummary[]
  /** Optional GitHub summary page override. */
  githubSummaryOverride?: Partial<GitHubSummaryPage>
}

interface DemoBrowserSessionState {
  session_id: SessionId
  state: BrowserSessionLifecycleState
  url: string
  history: string[]
  historyIdx: number
  viewport: BrowserViewport
  targetGen: number
  docEpoch: number
  frameSeq: number
  latestFrame: BrowserFrameSummary | null
  consoleEntries: BrowserConsoleEntry[]
  networkEntries: BrowserNetworkEntry[]
}

const DEMO_DEFAULT_BROWSER_URL = 'http://localhost:1420/demo-app'
const DEMO_DEFAULT_VIEWPORT: BrowserViewport = { ...DEFAULT_BROWSER_VIEWPORT }

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff
  for (let i = 0; i < bytes.length; i += 1) {
    c ^= bytes[i]
    for (let k = 0; k < 8; k += 1) {
      c = (c >>> 1) ^ (0xedb88320 & -(c & 1))
    }
  }
  return (c ^ 0xffffffff) >>> 0
}

function makePngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length)
  const view = new DataView(out.buffer)
  view.setUint32(0, data.length, false)
  for (let i = 0; i < 4; i += 1) {
    out[4 + i] = type.charCodeAt(i)
  }
  out.set(data, 8)
  const crc = crc32(out.subarray(4, 8 + data.length))
  view.setUint32(8 + data.length, crc, false)
  return out
}

/**
 * Builds a standards-compliant 1x1 PNG with an ancillary `tEXt` metadata chunk sized above
 * `MAX_BROWSER_FRAME_CHUNK_BYTES` (32 KiB) so DemoTransport & Vitest exercise multi-chunk
 * `read_browser_frame_chunk` -> `Uint8Array` -> `Blob` -> `URL.createObjectURL` end-to-end.
 */
function buildDemoMultiChunkPng(): Uint8Array {
  const sig = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
  const ihdr = makePngChunk(
    'IHDR',
    new Uint8Array([0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]),
  )
  // Valid zlib stream for 1x1 RGBA pixel (filter byte 0 + #e5e7ebff)
  const idat = makePngChunk(
    'IDAT',
    new Uint8Array([0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff]),
  )
  const textPayload = new Uint8Array(36_000)
  const prefix = 'Comment\0Hexagon Demo Frame '
  for (let i = 0; i < prefix.length; i += 1) {
    textPayload[i] = prefix.charCodeAt(i)
  }
  textPayload.fill(0x2e, prefix.length)
  const textChunk = makePngChunk('tEXt', textPayload)
  const iend = makePngChunk('IEND', new Uint8Array(0))

  const total = sig.length + ihdr.length + idat.length + textChunk.length + iend.length
  const png = new Uint8Array(total)
  let offset = 0
  for (const part of [sig, ihdr, idat, textChunk, iend]) {
    png.set(part, offset)
    offset += part.length
  }
  return png
}

const DEMO_FRAME_PNG_BYTES = buildDemoMultiChunkPng()

const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

function bytesToBase64(bytes: Uint8Array): string {
  if (typeof btoa === 'function') {
    let bin = ''
    const step = 0x4000
    for (let i = 0; i < bytes.length; i += step) {
      const slice = bytes.subarray(i, Math.min(bytes.length, i + step))
      bin += String.fromCharCode(...slice)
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

/**
 * Truncates an auto-generated Bot/Group/Session title on clean clause, whitespace, or CJK
 * punctuation boundaries without ever slicing ASCII words (e.g. `"thre"`) or CJK phrases
 * (e.g. `"三位成"`) mid-word.
 */
export function formatDraftTitle(prompt: string, maxLen = 48): string {
  const normalized = prompt.replace(/\s+/g, ' ').trim()
  if (!normalized) return 'Custom Specialist'
  const chars = Array.from(normalized)
  if (chars.length <= maxLen) return normalized

  const slice = chars.slice(0, maxLen).join('')
  const minClausePos = Math.max(10, Math.floor(maxLen * 0.45))

  // 1. Prefer clean clause punctuation boundaries (`:`, `：`, `,`, `，`, `。`, `;`, `；`, `—`).
  for (let i = slice.length - 1; i >= minClausePos; i -= 1) {
    if (/[：:，,。.;；—–]/.test(slice[i])) {
      const candidate = slice.slice(0, i).trim()
      if (candidate.length >= minClausePos) return candidate
    }
  }

  // 2. Next prefer whitespace word boundaries for Latin/spaced scripts so no word is cut in half.
  const lastSpace = slice.lastIndexOf(' ')
  if (lastSpace >= minClausePos) {
    return slice.slice(0, lastSpace).replace(/[：:，,。.;；—–-]+$/, '').trim()
  }

  // 3. For unbroken CJK strings exceeding maxLen, fall back cleanly on code-point boundary.
  return slice.replace(/[：:，,。.;；—–-]+$/, '').trim() || 'Custom Specialist'
}

function extractSafeOrigin(rawUrl: string): string {
  try {
    return new URL(rawUrl).origin
  } catch {
    return 'http://localhost:1420'
  }
}

const LOCAL_HOST = { kind: 'local_host' } as const
const DEMO_REPO_HASH = 'e35aeb872baedcda2e80633d4e4dcd0e03710acd000000000000000000000001'
const DEMO_REPO_SCOPE_ID = `git-${DEMO_REPO_HASH}`
const DEMO_DIR_HASH = '7f9c2ba1d4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7081'
const DEMO_DIR_SCOPE_ID = `dir-${DEMO_DIR_HASH}`
const DEBUG_LOG_MAX_BYTES = 50 * 1024 * 1024

function estimateTokens(text: string): number {
  return Math.max(1, Math.ceil(text.trim().length / 4))
}

function nowMs(): SafeU64 {
  return Date.now()
}

export class DemoTransport implements HexClient {
  readonly mode = 'demo' as const
  private readonly streamDelayMs: number
  public rejectEmergencyStop: ProtocolError | null
  public emergencyStopAckOverride: Partial<CuaEmergencyStopAck> | null
  public nextPickWorkspaceResult: PickWorkspaceResult | null
  public rejectPickWorkspace: ProtocolError | null = null
  public rejectUnbindWorkspace: ProtocolError | null = null
  public rejectCancelComposeDraft: ProtocolError | null = null
  public rejectGuideBackend: ProtocolError | null
  public rejectBindCredential: ProtocolError | null
  public cancelDraftEmitOrder: 'before_ack' | 'after_ack' | 'none' = 'before_ack'
  public composeDraftManualMode = false
  private idCounter = 100
  private streamSeq = 10
  private daemonInstanceEpoch: SafeU64 = 1
  private subs = new Map<SubscriptionId, DemoSub>()
  private retiredSubIds = new Set<SubscriptionId>()
  private resyncHandler: ResyncSnapshotHandler | null = null
  private hostErrorHandler: HostErrorHandler | null = null
  private hostCommandAckHandler: HostCommandAckHandler | null = null
  private workspaceBoundHandler: WorkspaceBoundHandler | null = null
  private timers = new Set<ReturnType<typeof setTimeout>>()

  private backends: AgentBackendStatus[]
  private fallbackChains: FallbackChain[]
  private bots: Bot[]
  private groups: Group[]
  private boundWorkspaces: BoundWorkspaceScope[]
  private sessions = new Map<SessionId, CanonicalSessionSnapshot>()
  private memories: MemoryEntry[]
  private drafts = new Map<string, AssemblyDraft>()
  private cancelledDraftIds = new Set<string>()
  private cuaRun: CuaRunSnapshot | null
  private microCardTick: UsageMicroCardTick
  private debugLogStatus: DebugLogStatus
  private browserSessions = new Map<SessionId, DemoBrowserSessionState>()
  private worktrees: WorktreeSummary[]
  private hookPlans = new Map<string, HookApprovalRequestSummary>()
  private githubSummaryOverride: Partial<GitHubSummaryPage> | null
  private mcpServers: McpServerSummary[]
  private skillManifests: SkillManifestSummary[]
  private skillBindings: SkillBindingSummary[]
  private ptySessions = new Map<PtySessionId, PtySessionSummary>()
  private upgradeStatus: UpgradeStatusSnapshot
  private recoveryCheckpoints: RecoveryCheckpointSummary[]
  // Wave 3 state
  private providerPresets: ProviderPresetView[]
  private services: ServiceView[]
  private preparedServiceDrafts = new Map<string, { draft: ServiceDraftInput; prepared: PreparedServiceDraft }>()
  private connectors: ConnectorView[]
  private connectorPlans = new Map<string, ConnectorAuthPlan>()
  private projects: ProjectEntry[]
  private quotaWindows: QuotaWindow[]
  private keepAwakeState: KeepAwakeState
  private backendUpdates: BackendUpdateInfo[]
  private backendUpdatePlans = new Map<string, BackendUpdatePlan>()
  private lookAroundSuggestions: LookAroundSuggestion[]
  private needsYouEntries: NeedsYouEntry[]
  private workspaceFiles: DemoWorkspaceFile[]
  private turnDiffs = new Map<SessionId, TurnDiffSnapshot>()
  private modelSelections = new Map<string, ResolvedModelSelection>()
  public demoCliStatus: CliStatusResult = { status: 'unavailable' }
  public demoNotificationsEnabled = false
  public readonly w3: DemoW3Controller
  private navigateHandler: DesktopNavigateHandler | null = null
  private attachmentsHandler: DesktopAttachmentsHandler | null = null
  private mediaBatchHandler: DesktopMediaBatchStartedHandler | null = null

  constructor(options: DemoTransportOptions = {}) {
    this.streamDelayMs = options.streamDelayMs ?? 12
    this.rejectEmergencyStop = options.rejectEmergencyStop ?? null
    this.emergencyStopAckOverride = options.emergencyStopAckOverride ?? null
    this.nextPickWorkspaceResult = options.nextPickWorkspaceResult ?? null
    this.rejectGuideBackend = options.rejectGuideBackend ?? null
    this.rejectBindCredential = options.rejectBindCredential ?? null
    const baseTs = 1765700000000

    this.backends = [
      {
        backend_id: 'claude-code',
        host_id: LOCAL_HOST,
        display_name: 'Claude Code CLI',
        kind: 'cli',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: true,
          session_resume: true,
          multimodal_vision: true,
          exact_usage_tokens: true,
          quota_probe: true,
          cua_compatible: true,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: {
            kind: 'available',
            resolved_path: '/opt/homebrew/bin/claude',
            version: '1.0.32',
            binary_fingerprint: 'a1b2c3d4e5f60718293a4b5c6d7e8f901234567890abcdef1234567890abcdef',
          },
          auth: 'authenticated',
          protocol: { kind: 'cli' },
          profile_name: 'default',
          driver_version: '0.2.0',
          privilege_boundary: 'local_user_privilege',
          inspected_at_ms: baseTs,
        },
        ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
        available_models: ['claude-sonnet-4-5', 'claude-opus-4-1'],
        quota: {
          backend_id: 'claude-code',
          host_id: LOCAL_HOST,
          status: { kind: 'available' },
          remaining_percent: 74,
          remaining_units: 740,
          reset_at_ms: baseTs + 3_600_000 * 4,
          source: 'observed_local',
          authoritative: true,
          freshness_at_ms: baseTs,
        },
        credential_handle_id: 'kc_claude_default',
      },
      {
        backend_id: 'codex-acp',
        host_id: LOCAL_HOST,
        display_name: 'Codex ACP Agent',
        kind: 'acp',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: true,
          session_resume: true,
          multimodal_vision: true,
          exact_usage_tokens: false,
          quota_probe: true,
          cua_compatible: true,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: {
            kind: 'available',
            resolved_path: '/usr/local/bin/codex',
            version: '0.18.0',
            binary_fingerprint: '1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff',
          },
          auth: 'unknown',
          protocol: { kind: 'acp' },
          profile_name: 'work',
          driver_version: '0.2.0',
          privilege_boundary: 'local_user_privilege',
          inspected_at_ms: baseTs,
        },
        ui_status: {
          primary: 'unauthenticated',
          sub_badges: ['auth_unknown'],
          cooling_down_until_ms: null,
        },
        available_models: ['gpt-5-codex', 'o4-mini'],
        quota: {
          backend_id: 'codex-acp',
          host_id: LOCAL_HOST,
          status: { kind: 'available' },
          remaining_percent: 88,
          remaining_units: 880,
          reset_at_ms: baseTs + 3_600_000 * 12,
          source: 'estimated',
          authoritative: false,
          freshness_at_ms: baseTs,
        },
        credential_handle_id: null,
      },
      {
        backend_id: 'gemini-cli',
        host_id: LOCAL_HOST,
        display_name: 'Gemini CLI',
        kind: 'cli',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: true,
          session_resume: false,
          multimodal_vision: true,
          exact_usage_tokens: true,
          quota_probe: false,
          cua_compatible: false,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: {
            kind: 'ambiguous',
            candidate_paths: ['/opt/homebrew/bin/gemini', '/Users/dev/.npm-global/bin/gemini'],
            pinned_path: null,
          },
          auth: 'signed_out',
          protocol: { kind: 'unknown' },
          profile_name: null,
          driver_version: '0.2.0',
          privilege_boundary: 'local_user_privilege',
          inspected_at_ms: baseTs,
        },
        ui_status: {
          primary: 'not_installed',
          sub_badges: ['ambiguous_binary'],
          cooling_down_until_ms: null,
        },
        available_models: ['gemini-2.5-pro', 'gemini-2.5-flash'],
        quota: null,
        credential_handle_id: null,
      },
      {
        backend_id: 'opencode-cli',
        host_id: LOCAL_HOST,
        display_name: 'OpenCode Helper',
        kind: 'cli',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: false,
          session_resume: false,
          multimodal_vision: false,
          exact_usage_tokens: false,
          quota_probe: false,
          cua_compatible: false,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: {
            kind: 'blocked',
            reason: 'macOS code signature verification failed (quarantine flag present)',
          },
          auth: 'not_required',
          protocol: { kind: 'unknown' },
          profile_name: null,
          driver_version: '0.2.0',
          privilege_boundary: 'restricted_helper',
          inspected_at_ms: baseTs,
        },
        ui_status: {
          primary: 'not_installed',
          sub_badges: ['blocked_signature'],
          cooling_down_until_ms: null,
        },
        available_models: ['qwen3-coder'],
        quota: null,
        credential_handle_id: null,
      },
      {
        backend_id: 'anthropic-api',
        host_id: LOCAL_HOST,
        display_name: 'Anthropic Direct API',
        kind: 'direct_llm',
        capabilities: {
          streaming: true,
          native_tools: true,
          mcp_injection: true,
          session_resume: false,
          multimodal_vision: true,
          exact_usage_tokens: true,
          quota_probe: true,
          cua_compatible: false,
          cancel_inflight: true,
        },
        orthogonal: {
          installation: { kind: 'available', resolved_path: null, version: '2025-05', binary_fingerprint: null },
          auth: 'configured',
          protocol: { kind: 'acp' },
          profile_name: 'api-prod',
          driver_version: '0.2.0',
          privilege_boundary: 'restricted_helper',
          inspected_at_ms: baseTs,
        },
        ui_status: {
          primary: 'quota_exhausted',
          sub_badges: ['degraded'],
          cooling_down_until_ms: baseTs + 900_000,
        },
        available_models: ['claude-sonnet-4-5', 'claude-haiku-3-5'],
        quota: {
          backend_id: 'anthropic-api',
          host_id: LOCAL_HOST,
          status: { kind: 'exhausted', reset_at_ms: baseTs + 900_000 },
          remaining_percent: 0,
          remaining_units: 0,
          reset_at_ms: baseTs + 900_000,
          source: 'exact',
          authoritative: true,
          freshness_at_ms: baseTs,
        },
        credential_handle_id: 'kc_anthropic_api',
      },
    ]

    this.fallbackChains = [
      {
        chain_id: 'chain-primary',
        name: 'Primary Coding Chain',
        shared: true,
        slots: [
          {
            backend_id: 'claude-code',
            model_id: 'claude-sonnet-4-5',
            effort: 'high',
            permission_profile: 'standard_workspace',
            health: { kind: 'ready' },
          },
          {
            backend_id: 'codex-acp',
            model_id: 'gpt-5-codex',
            effort: 'medium',
            permission_profile: 'standard_workspace',
            health: { kind: 'ready' },
          },
          {
            backend_id: 'anthropic-api',
            model_id: 'claude-haiku-3-5',
            effort: 'low',
            permission_profile: 'read_only',
            health: { kind: 'cooling_down', until_ms: baseTs + 900_000 },
          },
        ],
        updated_at_ms: baseTs,
      },
      {
        chain_id: 'chain-review',
        name: 'Fast Review Chain',
        shared: true,
        slots: [
          {
            backend_id: 'codex-acp',
            model_id: 'gpt-5-codex',
            effort: 'high',
            permission_profile: 'read_only',
            health: { kind: 'ready' },
          },
          {
            backend_id: 'claude-code',
            model_id: 'claude-opus-4-1',
            effort: 'high',
            permission_profile: 'read_only',
            health: { kind: 'ready' },
          },
        ],
        updated_at_ms: baseTs,
      },
    ]

    this.bots = [
      {
        bot_id: 'bot-architect',
        display_name: 'Architect',
        color_token: 'c2',
        soul: {
          markdown:
            '# Architect\n\nFocus on clean boundaries, minimal state, and explicit failure modes.\n\n- Verify invariants before editing.\n- Keep changes scoped and reversible.',
          soul_rev: 3,
          estimated_tokens: 34,
          updated_at_ms: baseTs,
        },
        fallback_chain_id: 'chain-primary',
        tool_permissions: { kind: 'standard_workspace' },
        created_at_ms: baseTs - 86_400_000,
        updated_at_ms: baseTs,
      },
      {
        bot_id: 'bot-coder',
        display_name: 'Builder',
        color_token: 'c3',
        soul: {
          markdown:
            '# Builder\n\nWrite crisp, well-tested TypeScript and Rust code.\n\n- Prefer small composable helpers.\n- Always attach regression tests.',
          soul_rev: 2,
          estimated_tokens: 28,
          updated_at_ms: baseTs,
        },
        fallback_chain_id: 'chain-primary',
        tool_permissions: { kind: 'standard_workspace' },
        created_at_ms: baseTs - 86_400_000,
        updated_at_ms: baseTs,
      },
      {
        bot_id: 'bot-reviewer',
        display_name: 'Reviewer',
        color_token: 'c4',
        soul: {
          markdown:
            '# Reviewer\n\nAudit diffs for race conditions, fail-closed gaps, and accessibility regressions.',
          soul_rev: 1,
          estimated_tokens: 19,
          updated_at_ms: baseTs,
        },
        fallback_chain_id: 'chain-review',
        tool_permissions: { kind: 'read_only' },
        created_at_ms: baseTs - 86_400_000,
        updated_at_ms: baseTs,
      },
    ]

    this.groups = [
      {
        group_id: 'group-core',
        display_name: 'Core Engineering Squad',
        color_token: 'c6',
        member_bot_ids: ['bot-architect', 'bot-coder', 'bot-reviewer'],
        policy: {
          routing_mode: { kind: 'smart_route', max_active_bots: 2 },
          max_bot_hops: 3,
        },
        created_at_ms: baseTs - 43_200_000,
        updated_at_ms: baseTs,
      },
    ]

    const repoScope: BoundWorkspaceScope = {
      kind: 'git_repo',
      scope_id: DEMO_REPO_SCOPE_ID,
      common_dir_hash: DEMO_REPO_HASH,
      display_name: 'hexagon-app',
      branch: 'main',
      dirty_count: 2,
    }
    const dirScope: BoundWorkspaceScope = {
      kind: 'directory',
      scope_id: DEMO_DIR_SCOPE_ID,
      dir_hash: DEMO_DIR_HASH,
      display_name: 'billing-service',
    }
    this.boundWorkspaces = [repoScope, dirScope]

    this.memories = [
      {
        memory_id: 'mem-ws-1',
        scope: { kind: 'workspace', scope_id: DEMO_REPO_SCOPE_ID },
        kind: 'convention',
        source: 'manual',
        content: 'Use OKLCH semantic CSS variables only; never hardcode hex or rgb values.',
        provenance: 'Edited by user',
        confidence: 1,
        pinned: true,
        supersedes: null,
        tombstoned_at_ms: null,
        undo_deadline_ms: null,
        created_at_ms: baseTs - 20_000_000,
        updated_at_ms: baseTs - 10_000_000,
      },
      {
        memory_id: 'mem-ws-2',
        scope: { kind: 'workspace', scope_id: DEMO_REPO_SCOPE_ID },
        kind: 'pitfall',
        source: 'auto_distilled',
        content: 'Always attach hex://server-frame listener before invoking hex_stream_subscribe.',
        provenance: 'Distilled from session sess-demo-repo',
        confidence: 0.94,
        pinned: false,
        supersedes: null,
        tombstoned_at_ms: null,
        undo_deadline_ms: null,
        created_at_ms: baseTs - 15_000_000,
        updated_at_ms: baseTs - 5_000_000,
      },
      {
        memory_id: 'mem-global-1',
        scope: { kind: 'bot_experience', bot_id: 'bot-architect' },
        kind: 'recipe',
        source: 'auto_distilled',
        content: 'Start reviews by checking concurrency boundaries and fail-closed defaults.',
        provenance: 'Cross-workspace pattern',
        confidence: 0.89,
        pinned: true,
        supersedes: null,
        tombstoned_at_ms: null,
        undo_deadline_ms: null,
        created_at_ms: baseTs - 30_000_000,
        updated_at_ms: baseTs - 8_000_000,
      },
      {
        memory_id: 'mem-global-2',
        scope: { kind: 'user_preference' },
        kind: 'preference',
        source: 'manual',
        content: 'Prefer concise, direct answers with concrete file references.',
        provenance: 'User preference',
        confidence: 1,
        pinned: false,
        supersedes: null,
        tombstoned_at_ms: null,
        undo_deadline_ms: null,
        created_at_ms: baseTs - 40_000_000,
        updated_at_ms: baseTs - 12_000_000,
      },
      {
        memory_id: 'mem-group-1',
        scope: { kind: 'group_convention', group_id: 'group-core' },
        kind: 'convention',
        source: 'manual',
        content: 'Architect defines contracts first; Reviewer verifies edge cases before sign-off.',
        provenance: 'Group charter',
        confidence: 1,
        pinned: true,
        supersedes: null,
        tombstoned_at_ms: null,
        undo_deadline_ms: null,
        created_at_ms: baseTs - 25_000_000,
        updated_at_ms: baseTs - 6_000_000,
      },
    ]

    const welcomeSession: CanonicalSessionSnapshot = {
      summary: {
        session_id: 'sess-welcome',
        host_id: LOCAL_HOST,
        title: 'Quick Start',
        target: { kind: 'direct_bot', bot_id: 'bot-architect' },
        workspace: { kind: 'unbound' },
        last_seq: 0,
        is_running: false,
        active_cua_state: null,
        created_at_ms: baseTs,
        updated_at_ms: baseTs,
      },
      from_seq: 0,
      head_seq: 0,
      truncated: false,
      entries: [],
      active_turns: [],
      active_cua: null,
      context_usage: {
        used_tokens: 24_000,
        window_tokens: 200_000,
        auto_compact_threshold_pct: 80,
        breakdown: {
          system_rules: 6_000,
          mcp_schemas: 4_000,
          memory: 2_000,
          conversation: 4_000,
          output_reserve: 8_000,
        },
      },
    }

    const repoEntries: TimelineEntry[] = [
      {
        seq: 1,
        session_id: 'sess-demo-repo',
        timestamp_ms: baseTs - 180_000,
        kind: {
          kind: 'user_message',
          text: 'Inspect the transport layer and verify fallback switchover handling.',
          attachments: [],
          mentions: [],
        },
      },
      {
        seq: 2,
        session_id: 'sess-demo-repo',
        timestamp_ms: baseTs - 170_000,
        kind: {
          kind: 'switchover_notice',
          trace: {
            session_id: 'sess-demo-repo',
            turn_id: 'turn-seed-1',
            bot_id: 'bot-architect',
            from_attempt_epoch: 1,
            to_attempt_epoch: 2,
            from_backend_id: 'anthropic-api',
            from_model_id: 'claude-sonnet-4-5',
            to_backend_id: 'claude-code',
            to_model_id: 'claude-sonnet-4-5',
            reason: 'rate_limited',
            handoff_used: true,
            synced_through_seq: 1,
            timestamp_ms: baseTs - 170_000,
            summary: 'Rate limit reached — switched to Claude Code CLI with context preserved',
          },
        },
      },
      {
        seq: 3,
        session_id: 'sess-demo-repo',
        timestamp_ms: baseTs - 155_000,
        kind: {
          kind: 'assistant_message',
          bot_id: 'bot-architect',
          turn_id: 'turn-seed-1',
          attempt_epoch: 2,
          backend_id: 'claude-code',
          model_id: 'claude-sonnet-4-5',
          text: 'Verified the transport bridge and fallback chain:\n\n1. `hex://server-frame` listener attaches before `hex_stream_subscribe`.\n2. Per-subscription `last_seq` deduplicates replayed frames.\n3. Fail-closed guard halts automatic retry when `outcome_unknown` is detected.',
          reasoning_summary: {
            summary_text: 'Checked Tauri invoke contracts, stream seq monotonicity, and fail-closed write fences.',
            duration_ms: 2400,
            tok_per_sec: 68.4,
          },
          tool_receipts: [
            {
              call_id: 'call-read-1',
              tool_name: 'fs_read',
              tier: 'read_chip',
              status: 'committed',
              summary: 'ui/src/transport/tauriTransport.ts',
              affected_target: 'ui/src/transport/tauriTransport.ts',
            },
            {
              call_id: 'call-cmd-1',
              tool_name: 'shell_exec',
              tier: 'write_or_command_card',
              status: 'committed',
              summary: 'vitest run transport.test.ts — 6 passed (0.8s)',
              affected_target: 'ui/src/transport',
            },
          ],
        },
      },
    ]

    const defaultCua: CuaRunSnapshot =
      options.initialCua !== undefined
        ? (options.initialCua as CuaRunSnapshot)
        : {
            cua_run_id: 'cua-demo-1',
            session_id: 'sess-demo-repo',
            host_id: LOCAL_HOST,
            target: {
              kind: 'builtin_browser',
              target_id: 'tab-1',
              url: 'http://localhost:1420/demo-app',
            },
            state: 'running_background',
            status_summary: 'Checking checkout form layout contrast in background tab',
            decision_prompt: null,
            started_at_ms: baseTs - 45_000,
            updated_at_ms: baseTs,
          }

    this.cuaRun = options.initialCua === null ? null : defaultCua

    const repoSession: CanonicalSessionSnapshot = {
      summary: {
        session_id: 'sess-demo-repo',
        host_id: LOCAL_HOST,
        title: 'Transport & Fallback Audit',
        target: { kind: 'direct_bot', bot_id: 'bot-architect' },
        workspace: repoScope,
        last_seq: 3,
        is_running: false,
        active_cua_state: this.cuaRun?.state ?? null,
        created_at_ms: baseTs - 300_000,
        updated_at_ms: baseTs - 155_000,
      },
      from_seq: 0,
      head_seq: 3,
      truncated: false,
      entries: repoEntries,
      active_turns: [],
      active_cua: this.cuaRun,
      context_usage: {
        used_tokens: 92_000,
        window_tokens: 200_000,
        auto_compact_threshold_pct: 80,
        breakdown: {
          system_rules: 8_000,
          mcp_schemas: 12_000,
          memory: 6_000,
          conversation: 58_000,
          output_reserve: 8_000,
        },
      },
    }

    this.sessions.set(welcomeSession.summary.session_id, welcomeSession)
    this.sessions.set(repoSession.summary.session_id, repoSession)

    this.microCardTick = {
      live_tok_per_sec: 64.2,
      primary_backend_id: 'claude-code',
      primary_backend_name: 'Claude Code CLI',
      primary_remaining_percent: 74,
      measurement_source: 'observed_local',
      timestamp_ms: baseTs,
    }

    const defaultWorkspaces = options.initialDebugLogStatus?.workspaces ?? [
      {
        workspace_scope_id: DEMO_REPO_SCOPE_ID,
        display_name: 'hexagon-app',
        bytes: 2_516_582, // ~2.4 MB
        file_count: 4,
      },
      {
        workspace_scope_id: DEMO_DIR_SCOPE_ID,
        display_name: 'billing-service',
        bytes: 419_430, // ~409.6 KB
        file_count: 2,
      },
    ]
    const globalBytes = options.initialDebugLogStatus?.global_bytes ?? 419_430 // ~409.6 KB -> total ~3.2 MB
    const totalBytes =
      options.initialDebugLogStatus?.total_bytes ??
      globalBytes + defaultWorkspaces.reduce((sum, w) => sum + w.bytes, 0)
    this.debugLogStatus = {
      enabled: options.initialDebugLogStatus?.enabled ?? false,
      total_bytes: totalBytes,
      max_bytes: options.initialDebugLogStatus?.max_bytes ?? DEBUG_LOG_MAX_BYTES,
      global_bytes: globalBytes,
      workspaces: defaultWorkspaces.map((w) => ({ ...w })),
    }

    this.githubSummaryOverride = options.githubSummaryOverride ?? null

    this.worktrees = options.initialWorktrees
      ? options.initialWorktrees.map((w) => ({ ...w }))
      : [
          {
            worktree_id: 'wt-shared-main',
            workspace_scope_id: DEMO_REPO_SCOPE_ID,
            kind: 'shared_checkout',
            branch_name: 'main',
            head_oid: '0ff1b21',
            display_label: 'hexagon-app (main)',
            lifecycle: { kind: 'active' },
            active_turn_count: 0,
            destructive_git_blocked: false,
            active_leases: [],
            account_scope: { host: 'github.com', account_id: 'hexagon-org' },
          },
          {
            worktree_id: 'wt-managed-feat',
            workspace_scope_id: DEMO_REPO_SCOPE_ID,
            kind: 'managed_worktree',
            branch_name: 'feat/w2a-browser',
            head_oid: '89c37e0',
            display_label: 'worktree · feat/w2a-browser',
            lifecycle: { kind: 'active' },
            active_turn_count: 0,
            destructive_git_blocked: false,
            active_leases: [],
            account_scope: { host: 'github.com', account_id: 'hexagon-org' },
          },
        ]

    this.mcpServers = options.initialMcpServers
      ? options.initialMcpServers.map((s) => ({ ...s }))
      : [
          {
            server_id: 'mcp-filesystem',
            name: 'Filesystem MCP',
            server_fingerprint: '11'.repeat(32),
            workspace_scope_id: DEMO_REPO_SCOPE_ID,
            enabled: true,
            shared_across_sessions: true,
            state: {
              kind: 'warm',
              last_active_at_ms: baseTs - 30_000,
              active_calls: 0,
              observed_rss_bytes: 38 * 1024 * 1024,
            },
            cached_tool_count: 6,
            cached_tools: [
              { name: 'read_file', description: 'Read workspace file', schema_digest: 'aa'.repeat(32), minimum_autonomy: 'l0' },
              { name: 'search_files', description: 'Search workspace files', schema_digest: 'bb'.repeat(32), minimum_autonomy: 'l0' },
            ],
            idle_timeout_ms: 300_000,
            scale_to_zero_remaining_ms: 210_000,
            observed_rss_bytes: 38 * 1024 * 1024,
            max_rss_bytes: 256 * 1024 * 1024,
            spawn_count: 3,
            secret_refs: [],
          },
          {
            server_id: 'mcp-github',
            name: 'GitHub MCP',
            server_fingerprint: '22'.repeat(32),
            workspace_scope_id: null,
            enabled: true,
            shared_across_sessions: true,
            state: { kind: 'dormant' },
            cached_tool_count: 14,
            cached_tools: [
              { name: 'list_pull_requests', description: 'List open pull requests', schema_digest: 'cc'.repeat(32), minimum_autonomy: 'l0' },
            ],
            idle_timeout_ms: 300_000,
            scale_to_zero_remaining_ms: null,
            observed_rss_bytes: 0,
            max_rss_bytes: 256 * 1024 * 1024,
            spawn_count: 1,
            secret_refs: [{ scheme: 'keychain', redacted_label: 'keychain:github-main', credential_handle_id: 'kc_gh_main' }],
          },
          {
            server_id: 'mcp-postgres',
            name: 'Postgres Readonly MCP',
            server_fingerprint: '33'.repeat(32),
            workspace_scope_id: DEMO_REPO_SCOPE_ID,
            enabled: true,
            shared_across_sessions: false,
            state: { kind: 'starting', started_at_ms: baseTs - 1200 },
            cached_tool_count: 5,
            cached_tools: [],
            idle_timeout_ms: 300_000,
            scale_to_zero_remaining_ms: null,
            observed_rss_bytes: 12 * 1024 * 1024,
            max_rss_bytes: 256 * 1024 * 1024,
            spawn_count: 2,
            secret_refs: [],
          },
          {
            server_id: 'mcp-playwright',
            name: 'Playwright MCP',
            server_fingerprint: '44'.repeat(32),
            workspace_scope_id: null,
            enabled: true,
            shared_across_sessions: true,
            state: { kind: 'draining', drain_started_at_ms: baseTs - 4000 },
            cached_tool_count: 9,
            cached_tools: [],
            idle_timeout_ms: 300_000,
            scale_to_zero_remaining_ms: null,
            observed_rss_bytes: 94 * 1024 * 1024,
            max_rss_bytes: 512 * 1024 * 1024,
            spawn_count: 4,
            secret_refs: [],
          },
          {
            server_id: 'mcp-indexer',
            name: 'Semantic Indexer MCP',
            server_fingerprint: '55'.repeat(32),
            workspace_scope_id: DEMO_REPO_SCOPE_ID,
            enabled: true,
            shared_across_sessions: true,
            state: {
              kind: 'tripped',
              reason: { kind: 'rss_limit_exceeded', observed_bytes: 278 * 1024 * 1024, max_bytes: 256 * 1024 * 1024 },
              tripped_at_ms: baseTs - 15_000,
              cooldown_until_ms: baseTs + 45_000,
            },
            cached_tool_count: 4,
            cached_tools: [],
            idle_timeout_ms: 300_000,
            scale_to_zero_remaining_ms: null,
            observed_rss_bytes: 278 * 1024 * 1024,
            max_rss_bytes: 256 * 1024 * 1024,
            spawn_count: 5,
            secret_refs: [],
          },
        ]

    this.skillManifests = [
      {
        name: 'code-review',
        trigger_description: 'Structured diff review focusing on concurrency safety and edge cases',
        scope: { kind: 'global' },
        content_digest: 'a1'.repeat(32),
        revision: 2,
        slash_command: {
          command: '/review',
          description: 'Run structured diff audit',
          target: { kind: 'skill', skill_name: 'code-review' },
          min_autonomy: 'l0',
        },
        lifecycle_hook: null,
      },
      {
        name: 'tdd-guard',
        trigger_description: 'Enforce failing regression test before modifying core modules',
        scope: { kind: 'workspace', workspace_scope_id: DEMO_REPO_SCOPE_ID },
        content_digest: 'b2'.repeat(32),
        revision: 1,
        slash_command: null,
        lifecycle_hook: {
          hook_id: 'hook-tdd-pre',
          event: 'pre_tool',
          timeout_ms: 5000,
          on_nonzero_exit: 'block_with_feedback',
        },
      },
      {
        name: 'a11y-audit',
        trigger_description: 'WCAG 2.2 AA contrast, focus ring, and keyboard reachability audit',
        scope: { kind: 'global' },
        content_digest: 'c3'.repeat(32),
        revision: 3,
        slash_command: {
          command: '/a11y',
          description: 'Audit UI accessibility',
          target: { kind: 'skill', skill_name: 'a11y-audit' },
          min_autonomy: 'l0',
        },
        lifecycle_hook: null,
      },
    ]

    this.skillBindings = [
      {
        target: { kind: 'bot', bot_id: 'bot-architect' },
        skill_name: 'code-review',
        content_digest: 'a1'.repeat(32),
        enabled: true,
        credential_ref: null,
      },
    ]

    this.upgradeStatus = {
      current_version: '0.2.0',
      phase: { kind: 'idle' },
      trial_timeout_ms: 45_000,
      snapshot_precheck: {
        verified: true,
        main_db_bytes: 1_240_000,
        required_disk_bytes: 3_100_000,
        available_disk_bytes: 120_000_000_000,
        main_sha256: 'd4'.repeat(32),
        has_wal_digest: true,
        has_shm_digest: true,
      },
      updated_at_ms: baseTs,
      ...options.upgradeStatus,
    }

    this.recoveryCheckpoints = options.recoveryCheckpoints
      ? options.recoveryCheckpoints.map((e) => ({ ...e }))
      : []

    // Wave 3 initial state
    this.providerPresets = DEMO_PROVIDER_PRESETS.map((p) => ({ ...p, example_models: [...p.example_models] }))
    this.services = makeDemoServices(baseTs)
    this.connectors = makeDemoConnectors()
    this.projects = makeDemoProjects(this.boundWorkspaces[0] ?? { kind: 'unbound' }, baseTs)
    this.quotaWindows = makeDemoQuotaWindows(baseTs)
    this.keepAwakeState = makeDemoKeepAwake()
    this.backendUpdates = makeDemoBackendUpdates(baseTs)
    this.lookAroundSuggestions = makeDemoLookAroundSuggestions(DEMO_REPO_SCOPE_ID, baseTs)
    this.needsYouEntries = makeDemoNeedsYou(DEMO_REPO_SCOPE_ID, baseTs)
    this.workspaceFiles = makeDemoWorkspaceFiles()
    this.w3 = new DemoW3Controller({
      sessions: this.sessions,
      bots: this.bots,
      groups: this.groups,
      services: this.services,
      mcpServers: this.mcpServers,
      skillManifests: this.skillManifests,
      memories: this.memories,
      needsYouEntries: this.needsYouEntries,
      nextId: (prefix) => this.nextId(prefix),
      nowMs,
      requireSession: (id) => this.requireSession(id),
      bytesToBase64,
      demoPngBytes: DEMO_FRAME_PNG_BYTES,
    })
  }

  nativeCommand(req: CommandRequest): Promise<CommandResponse> {
    try {
      assertCommandChannelAllowed('hex_native_command', req)
    } catch (err) {
      return Promise.reject(err)
    }
    return this.executeCommand(normalizeCommandForWire(req))
  }

  async confirmBackendUpdate(args: ConfirmBackendUpdateArgs): Promise<CommandResponse> {
    return this.executeConfirmBackendUpdate(args.planId, args.expectedPin)
  }

  private executeConfirmBackendUpdate(planId: string, expectedPin: string): CommandResponse {
    const plan = this.backendUpdatePlans.get(planId)
    if (!plan) {
      throw new ProtocolErrorException({
        code: 'not_found',
        message: `Backend update plan ${planId} not found`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (plan.expected_pin !== expectedPin) {
      throw new ProtocolErrorException({
        code: 'conflict',
        message: `Backend update plan ${planId} pin mismatch`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    const ts = nowMs()
    const info = this.backendUpdates.find((u) => u.backend_id === plan.backend_id)
    if (info) {
      info.installed_version = plan.target_version
      info.status = 'up_to_date'
    }
    this.emit((t) => t.kind === 'backend_update' && t.plan_id === plan.plan_id, {
      channel: 'backend_update_progress',
      event: {
        plan_id: plan.plan_id,
        backend_id: plan.backend_id,
        seq: 1,
        stage: 'completed',
        log_lines: [`Updated ${plan.backend_id} to ${plan.target_version}`],
        done: true,
        error: null,
        timestamp_ms: ts,
      },
    })
    return {
      op: 'backend_update_confirmed',
      plan_id: plan.plan_id,
      backend_id: plan.backend_id,
      started_at_ms: ts,
    }
  }

  async cliStatus(): Promise<CliStatusResult> {
    return { ...this.demoCliStatus }
  }

  async installCli(): Promise<CliStatusResult> {
    if (this.demoCliStatus.status === 'available') {
      this.demoCliStatus = { status: 'installed' }
    }
    return { ...this.demoCliStatus }
  }

  async enableNotifications(): Promise<boolean> {
    this.demoNotificationsEnabled = true
    return true
  }

  async pickComposerAttachments(sessionId: SessionId): Promise<DesktopAttachmentBatch> {
    return this.w3.pickComposerAttachments(sessionId)
  }

  async pasteComposerImage(sessionId: SessionId): Promise<DesktopAttachmentBatch> {
    return this.w3.pasteComposerImage(sessionId)
  }

  async pickAvatarImage(): Promise<DesktopPickedAttachment> {
    return this.w3.pickAvatarImage()
  }

  async cancelMediaBatch(batchId: string): Promise<void> {
    this.w3.cancelMediaBatch(batchId)
  }

  async revealInFinder(args: DesktopFileActionArgs): Promise<void> {
    this.w3.revealInFinder(args)
  }

  async openWith(args: DesktopFileActionArgs): Promise<void> {
    this.w3.openWith(args)
  }

  async setNotificationContext(ctx: DesktopNotificationContext): Promise<void> {
    this.w3.setNotificationContext(ctx)
  }

  async getSystemPermissionsStatus(): Promise<SystemPermissionRow[]> {
    return this.w3.getSystemPermissionsStatus()
  }

  async requestSystemPermission(kind: SystemPermissionKind): Promise<SystemPermissionRow> {
    return this.w3.requestSystemPermission(kind)
  }

  async openSystemPermissionSettings(_kind: SystemPermissionKind): Promise<void> {
    // Demo mode no-op
  }

  async getShellPathStatus(): Promise<ShellPathStatus> {
    return this.w3.getShellPathStatus()
  }

  setNavigateHandler(handler: DesktopNavigateHandler | null): void {
    this.navigateHandler = handler
  }

  setAttachmentsHandler(handler: DesktopAttachmentsHandler | null): void {
    this.attachmentsHandler = handler
  }

  setMediaBatchStartedHandler(handler: DesktopMediaBatchStartedHandler | null): void {
    this.mediaBatchHandler = handler
  }

  /** Helper for tests to simulate native `hex://navigate` desktop push. */
  public async emitNavigateEvent(ev: DesktopNavigateEvent): Promise<void> {
    await this.navigateHandler?.(ev)
  }

  /** Helper for tests to simulate native `hex://attachments` drag-in batch. */
  public async emitAttachmentsEvent(batch: DesktopAttachmentBatch): Promise<void> {
    await this.attachmentsHandler?.(batch)
  }

  /** Helper for tests to simulate native `hex://media-batch-started` event. */
  public emitMediaBatchStarted(ev: DesktopMediaBatchStartedEvent): void {
    this.mediaBatchHandler?.(ev)
  }

  /** Helper for tests to seed an authoritative NeedsYou entry into demo state. */
  public addTestNeedsYouEntry(entry: NeedsYouEntry): void {
    this.needsYouEntries.unshift(entry)
  }

  setResyncHandler(handler: ResyncSnapshotHandler | null): void {
    this.resyncHandler = handler
  }

  setHostErrorHandler(handler: HostErrorHandler | null): void {
    this.hostErrorHandler = handler
  }

  setHostCommandAckHandler(handler: HostCommandAckHandler | null): void {
    this.hostCommandAckHandler = handler
  }

  setWorkspaceBoundHandler(handler: WorkspaceBoundHandler | null): void {
    this.workspaceBoundHandler = handler
  }

  async ensureListenerReady(): Promise<void> {
    // No-op in DemoTransport; callbacks are bound in memory.
  }

  async pickAndBindWorkspace(): Promise<PickWorkspaceResult> {
    if (this.rejectPickWorkspace) {
      throw new ProtocolErrorException(this.rejectPickWorkspace)
    }
    if (this.nextPickWorkspaceResult) {
      const result = this.nextPickWorkspaceResult
      this.nextPickWorkspaceResult = null
      if (result.status === 'bound' && result.scope.kind !== 'unbound') {
        this.upsertBoundWorkspace(result.scope)
      }
      return result
    }
    const scope = makeDemoWorkspaceFromPath(`/Users/demo/workspace-${this.nextId('dir')}`)
    if (scope.kind !== 'unbound') {
      this.upsertBoundWorkspace(scope)
    }
    return { status: 'bound', scope }
  }

  /** Helper for tests/demos to simulate a host-pushed `hex://workspace-bound` drag-and-drop event. */
  public emitHostWorkspaceBound(scope: WorkspaceScope): void {
    if (scope.kind !== 'unbound') {
      this.upsertBoundWorkspace(scope)
    }
    void this.workspaceBoundHandler?.(scope)
  }

  private upsertBoundWorkspace(scope: BoundWorkspaceScope): void {
    const idx = this.boundWorkspaces.findIndex((w) => w.scope_id === scope.scope_id)
    if (idx >= 0) {
      this.boundWorkspaces[idx] = scope
    } else {
      this.boundWorkspaces.unshift(scope)
    }
  }

  getDaemonInstanceEpoch(): SafeU64 {
    return this.daemonInstanceEpoch
  }

  /** Helper for tests/demos to trigger an unsolicited host error without subscription_id. */
  public emitHostError(error: ProtocolError, requestId: string | null = null): void {
    this.hostErrorHandler?.(error, requestId)
  }

  /** Helper for tests/demos to simulate a host-pushed CommandAck (e.g. native Shift+Cmd+. hotkey). */
  public emitHostCommandAck(result: CommandResponse, requestId = 'host_hotkey_1'): void {
    this.hostCommandAckHandler?.(result, requestId)
  }

  /** Helper for tests/demos to trigger same-instance ResyncRequired with new unique subscription_id rotation. */
  public async simulateResyncRequired(options?: {
    subscriptionId?: SubscriptionId
    reason?: string
    currentHeadSeq?: SafeU64
  }): Promise<void> {
    const previousSubs = [...this.subs.values()]
    const targetSub =
      (options?.subscriptionId ? this.subs.get(options.subscriptionId) : previousSubs[0]) ?? null
    if (!targetSub) return
    const headSeq = assertSafeU64(options?.currentHeadSeq ?? this.streamSeq, 'current_head_seq')

    for (const sub of previousSubs) {
      this.retiredSubIds.add(sub.id)
      sub.lastSeq = null
    }
    this.subs.clear()

    const notice: ResyncNotice = {
      trigger: 'resync_required',
      subscriptionId: targetSub.id,
      reason: options?.reason ?? 'buffer_lagged',
      currentHeadSeq: headSeq,
      previousEpoch: this.daemonInstanceEpoch,
      daemonInstanceEpoch: this.daemonInstanceEpoch,
    }
    await this.resyncHandler?.(notice)

    for (const prev of previousSubs) {
      if (prev.handleState.disposed) continue
      const nextId = this.nextUniqueSubId(prev.topic)
      const sinceSeq = prev.id === targetSub.id ? headSeq : null
      const fresh: DemoSub = {
        id: nextId,
        topic: prev.topic,
        handlers: prev.handlers,
        lastSeq: sinceSeq,
        handleState: prev.handleState,
      }
      prev.handleState.currentId = nextId
      prev.handleState.sub = fresh
      this.subs.set(nextId, fresh)
    }
  }

  /** Helper for tests/demos to simulate a daemon restart (`daemon_instance_epoch` increment). */
  public async simulateDaemonEpochChange(nextEpoch?: SafeU64): Promise<void> {
    const previousEpoch = this.daemonInstanceEpoch
    const epoch = assertSafeU64(nextEpoch ?? previousEpoch + 1, 'daemon_instance_epoch')
    this.daemonInstanceEpoch = epoch

    const previousSubs = [...this.subs.values()]
    for (const sub of previousSubs) {
      this.retiredSubIds.add(sub.id)
      sub.lastSeq = null
    }
    this.subs.clear()

    const notice: ResyncNotice = {
      trigger: 'daemon_instance_epoch_changed',
      subscriptionId: null,
      reason: `daemon_instance_epoch changed (${previousEpoch} -> ${epoch})`,
      currentHeadSeq: null,
      previousEpoch,
      daemonInstanceEpoch: epoch,
    }
    await this.resyncHandler?.(notice)

    for (const prev of previousSubs) {
      if (prev.handleState.disposed) continue
      const nextId = this.nextUniqueSubId(prev.topic)
      const fresh: DemoSub = {
        id: nextId,
        topic: prev.topic,
        handlers: prev.handlers,
        lastSeq: null,
        handleState: prev.handleState,
      }
      prev.handleState.currentId = nextId
      prev.handleState.sub = fresh
      this.subs.set(nextId, fresh)
    }
  }

  private nextUniqueSubId(topic: StreamTopic): SubscriptionId {
    let candidate: SubscriptionId
    do {
      candidate = this.nextId(`sub_${topic.kind}`)
    } while (this.subs.has(candidate) || this.retiredSubIds.has(candidate))
    return candidate
  }

  private nextId(prefix: string): string {
    this.idCounter += 1
    return `${prefix}-${this.idCounter}`
  }

  private schedule(fn: () => void, delayMs: number): void {
    if (delayMs <= 0) {
      queueMicrotask(fn)
      return
    }
    const t = setTimeout(() => {
      this.timers.delete(t)
      fn()
    }, delayMs)
    this.timers.add(t)
  }

  private emit(predicate: (topic: StreamTopic) => boolean, payload: StreamPayload): SafeU64 {
    this.streamSeq += 1
    const seq = this.streamSeq
    for (const sub of this.subs.values()) {
      if (!predicate(sub.topic)) continue
      if (sub.lastSeq !== null && seq <= sub.lastSeq) continue
      sub.lastSeq = seq
      sub.handlers.onEvent(payload, seq)
    }
    return seq
  }

  /** Helper for tests to inject custom stream events into subscribed demo listeners. */
  public emitTestEvent(topicKind: StreamTopic['kind'], payload: StreamPayload): SafeU64 {
    return this.emit((t) => t.kind === topicKind, payload)
  }

  /** Helper for tests to inject synthetic D21 recovery checkpoints. */
  public setRecoveryCheckpoints(entries: RecoveryCheckpointSummary[]): void {
    this.recoveryCheckpoints = entries.map((e) => ({ ...e }))
  }

  /** Helper for tests to emit a synthetic PTY stream event. */
  public emitPtyEvent(ptySessionId: PtySessionId, event: PtyStreamEvent): SafeU64 {
    return this.emit(
      (t) => t.kind === 'pty_output' && t.pty_session_id === ptySessionId,
      { channel: 'pty_output', event },
    )
  }

  private ensureDemoBrowserSession(sessionId: SessionId, viewport?: BrowserViewport | null): DemoBrowserSessionState {
    const existing = this.browserSessions.get(sessionId)
    if (existing) return existing
    const ts = nowMs()
    const vp = viewport ?? { ...DEMO_DEFAULT_VIEWPORT }
    const created: DemoBrowserSessionState = {
      session_id: sessionId,
      state: 'closed',
      url: DEMO_DEFAULT_BROWSER_URL,
      history: [DEMO_DEFAULT_BROWSER_URL],
      historyIdx: 0,
      viewport: vp,
      targetGen: 1,
      docEpoch: 1,
      frameSeq: 1,
      latestFrame: null,
      consoleEntries: [
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'TypeError: Cannot read properties of undefined (reading "discountCents") at checkout.ts:84',
          source: 'console_api',
          category: null,
          timestamp_ms: ts - 5000,
        },
        {
          trust: 'untrusted_web_content',
          level: 'warn',
          text: 'Form submission blocked: invalid coupon payload',
          source: 'browser_log',
          category: 'validation',
          timestamp_ms: ts - 2000,
        },
      ],
      networkEntries: [
        {
          trust: 'untrusted_web_content',
          request_id: 'r1',
          method: 'POST',
          origin: 'http://localhost:1420',
          status: 422,
          mime: 'application/json',
          elapsed_ms: 148,
          failed_error: null,
        },
        {
          trust: 'untrusted_web_content',
          request_id: 'r2',
          method: 'GET',
          origin: 'http://localhost:1420',
          status: 200,
          mime: 'application/json',
          elapsed_ms: 42,
          failed_error: null,
        },
      ],
    }
    this.browserSessions.set(sessionId, created)
    return created
  }

  private buildBrowserFrame(bs: DemoBrowserSessionState, ts: SafeU64): BrowserFrameSummary {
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

  private buildRecoveryQueue(includeTerminal: boolean): RecoveryQueueSnapshot {
    const entries = this.recoveryCheckpoints
      .filter((e) => includeTerminal || (e.status !== 'completed' && e.status !== 'cancelled'))
      .map((e) => ({ ...e }))
    return {
      auto_resume_safe_count: entries.filter((e) => e.disposition.kind === 'auto_resume_safe').length,
      human_review_required_count: entries.filter(
        (e) =>
          e.disposition.kind === 'outcome_unknown_review' ||
          e.disposition.kind === 'pending_human_approval_review',
      ).length,
      halted_count: entries.filter((e) => e.disposition.kind === 'halted_max_attempts').length,
      entries,
    }
  }

  private buildCuaGlobalSnapshot(): CuaGlobalSnapshot {
    const activeRuns =
      this.cuaRun &&
      this.cuaRun.state !== 'idle' &&
      this.cuaRun.state !== 'completed' &&
      this.cuaRun.state !== 'aborted'
        ? [this.cuaRun]
        : []
    return {
      instance_epoch: this.daemonInstanceEpoch,
      active_run_count: activeRuns.length,
      active_runs: activeRuns,
    }
  }

  /** Helper for tests/UI demo to switch active CUA snapshot (e.g. builtin_browser <-> macos_app <-> idle null). */
  public setCuaSnapshot(snapshot: CuaRunSnapshot | null): void {
    const prev = this.cuaRun
    this.cuaRun = snapshot
    if (prev && (!snapshot || snapshot.session_id !== prev.session_id)) {
      const prevSess = this.sessions.get(prev.session_id)
      if (prevSess) {
        prevSess.active_cua = null
        prevSess.summary.active_cua_state = null
      }
    }
    if (snapshot) {
      const sess = this.sessions.get(snapshot.session_id)
      if (sess) {
        sess.active_cua = snapshot
        sess.summary.active_cua_state = snapshot.state
      }
      this.emit(
        (t) => t.kind === 'cua_status' && (!t.session_id || t.session_id === snapshot.session_id),
        { channel: 'cua_updated', snapshot },
      )
    }
    this.emit(
      (t) => t.kind === 'cua_global_status',
      { channel: 'cua_global_status', snapshot: this.buildCuaGlobalSnapshot() },
    )
  }

  async query(req: QueryRequest): Promise<QueryResponse> {
    switch (req.op) {
      case 'protocol_info':
        return {
          op: 'protocol_info',
          info: {
            protocol_version: PROTOCOL_VERSION,
            min_supported_version: MIN_SUPPORTED_PROTOCOL_VERSION,
            max_safe_js_integer: MAX_SAFE_JS_INTEGER,
            daemon_instance_epoch: this.daemonInstanceEpoch,
          },
          host: LOCAL_HOST,
        }

      case 'list_bound_workspaces':
        return {
          op: 'bound_workspaces',
          workspaces: this.boundWorkspaces.map((w) => ({ ...w })),
        }

      case 'list_sessions': {
        const q = (req.search ?? '').trim().toLowerCase()
        let list = [...this.sessions.values()].map((s) => ({ ...s.summary }))
        if (!req.include_archived) {
          list = list.filter((s) => !s.archived)
        }
        if (q) {
          list = list.filter((s) => {
            const ws = s.workspace.kind !== 'unbound' ? s.workspace.display_name.toLowerCase() : ''
            return s.title.toLowerCase().includes(q) || ws.includes(q)
          })
        }
        list.sort((a, b) => b.updated_at_ms - a.updated_at_ms)
        if (req.limit != null) list = list.slice(0, req.limit)
        return { op: 'session_list', sessions: list }
      }

      case 'load_session': {
        const snap = this.sessions.get(req.session_id)
        if (!snap) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Session ${req.session_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const since = req.since_seq ?? 0
        const entries = since > 0 ? snap.entries.filter((e) => e.seq > since) : [...snap.entries]
        return {
          op: 'session_loaded',
          snapshot: {
            ...snap,
            from_seq: since,
            entries,
            active_cua: this.cuaRun && this.cuaRun.session_id === snap.summary.session_id ? this.cuaRun : snap.active_cua,
          },
        }
      }

      case 'list_bots':
        return { op: 'bot_list', bots: this.bots.map((b) => ({ ...b, soul: { ...b.soul } })) }

      case 'get_bot': {
        const bot = this.bots.find((b) => b.bot_id === req.bot_id)
        if (!bot) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Bot ${req.bot_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'bot_detail', bot: { ...bot, soul: { ...bot.soul } } }
      }

      case 'list_groups':
        return { op: 'group_list', groups: this.groups.map((g) => ({ ...g })) }

      case 'get_group': {
        const group = this.groups.find((g) => g.group_id === req.group_id)
        if (!group) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Group ${req.group_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'group_detail', group: { ...group } }
      }

      case 'list_fallback_chains':
        return {
          op: 'fallback_chain_list',
          chains: this.fallbackChains.map((c) => ({ ...c, slots: c.slots.map((s) => ({ ...s })) })),
        }

      case 'query_memories': {
        const q = (req.search ?? '').trim().toLowerCase()
        const entries = this.memories.filter((m) => {
          if (!req.include_tombstoned && m.tombstoned_at_ms != null) return false
          if (req.scope) {
            if (m.scope.kind !== req.scope.kind) return false
            if (m.scope.kind === 'workspace' && req.scope.kind === 'workspace' && m.scope.scope_id !== req.scope.scope_id) {
              return false
            }
            if (m.scope.kind === 'bot_experience' && req.scope.kind === 'bot_experience' && m.scope.bot_id !== req.scope.bot_id) {
              return false
            }
            if (m.scope.kind === 'group_convention' && req.scope.kind === 'group_convention' && m.scope.group_id !== req.scope.group_id) {
              return false
            }
          }
          if (q && !m.content.toLowerCase().includes(q)) return false
          return true
        })
        return { op: 'memory_list', entries: entries.map((m) => ({ ...m })) }
      }

      case 'list_backends': {
        const filtered = req.kind_filter
          ? this.backends.filter((b) => b.kind === req.kind_filter)
          : this.backends
        return { op: 'backend_list', backends: filtered.map((b) => ({ ...b })) }
      }

      case 'get_usage_report':
        return {
          op: 'usage_report',
          report: this.buildUsageReport(req.window, req.dimension),
        }

      case 'export_usage_report':
        return {
          op: 'usage_export',
          export: this.buildUsageExport(req.window, req.format),
        }

      case 'get_cua_run':
        return {
          op: 'cua_run',
          run: this.cuaRun && this.cuaRun.session_id === req.session_id ? this.cuaRun : this.cuaRun,
        }

      case 'cua_global_snapshot':
        return {
          op: 'cua_global_snapshot',
          snapshot: this.buildCuaGlobalSnapshot(),
        }

      case 'debug_log_status':
        return {
          op: 'debug_log_status',
          status: {
            ...this.debugLogStatus,
            workspaces: this.debugLogStatus.workspaces.map((w) => ({ ...w })),
          },
        }

      case 'get_browser_frame_summary': {
        const bs = this.browserSessions.get(req.session_id)
        return {
          op: 'browser_frame_summary',
          session_id: req.session_id,
          state: bs?.state ?? 'closed',
          frame: bs?.latestFrame ? { ...bs.latestFrame } : null,
        }
      }

      case 'read_browser_frame_chunk': {
        const bs = this.browserSessions.get(req.session_id)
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
        const slice = DEMO_FRAME_PNG_BYTES.subarray(req.offset, end)
        const done = end >= totalBytes
        return {
          op: 'browser_frame_chunk',
          session_id: req.session_id,
          sequence: req.sequence,
          mime_type: 'image/png',
          total_bytes: totalBytes,
          offset: req.offset,
          data_base64: bytesToBase64(slice),
          next_offset: done ? null : end,
          done,
        }
      }

      case 'get_browser_diagnostics': {
        const bs = this.ensureDemoBrowserSession(req.session_id)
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
        let matching = this.worktrees.filter((w) => w.workspace_scope_id === req.workspace_scope_id)
        if (matching.length === 0) {
          const ws = this.boundWorkspaces.find((b) => b.scope_id === req.workspace_scope_id)
          if (ws && ws.kind === 'git_repo') {
            const seeded: WorktreeSummary = {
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
              account_scope: { host: 'github.com', account_id: 'hexagon-org' },
            }
            this.worktrees.push(seeded)
            matching = [seeded]
          }
        }
        return {
          op: 'worktree_list',
          workspace_scope_id: req.workspace_scope_id,
          worktrees: matching.map((w) => ({ ...w })),
        }
      }

      case 'fetch_git_hub_summary': {
        const ts = nowMs()
        const base: GitHubSummaryPage = {
          account_scope: req.account_scope,
          repository: req.repository,
          etag_cache_hit: true,
          not_modified_304: true,
          quota: {
            limit: 5000,
            remaining: 4620,
            remaining_percent: 92.4,
            reserve_ratio_bps: 1000,
            background_poll_allowed: true,
            reset_at_ms: ts + 3_600_000,
            updated_at_ms: ts,
          },
          pull_requests: [
            {
              number: 142,
              title: 'Wave 2A built-in annotation browser & PTY drawer',
              state: 'open',
              draft: false,
              head_ref: 'feat/w2a-browser',
              base_ref: 'main',
              author_login: 'hexagon-dev',
              updated_at_ms: ts - 600_000,
            },
            {
              number: 139,
              title: 'Centralized MCP scale-to-zero multiplexer',
              state: 'open',
              draft: true,
              head_ref: 'feat/mcp-mux',
              base_ref: 'main',
              author_login: 'hexagon-dev',
              updated_at_ms: ts - 3_600_000,
            },
          ],
          issues: [
            {
              number: 88,
              title: 'Verify TOCTOU hook verification digest preview',
              state: 'open',
              author_login: 'qa-lead',
              labels: ['security', 'scm'],
              updated_at_ms: ts - 7_200_000,
            },
          ],
          check_runs: [
            {
              run_id: 9001,
              pipeline_id: 'ci-main',
              trigger_event: 'pull_request',
              check_name: 'vitest / ui-gates',
              attempt: 1,
              started_at_ms: ts - 180_000,
              status: 'completed',
            },
            {
              run_id: 9002,
              pipeline_id: 'ci-main',
              trigger_event: 'pull_request',
              check_name: 'cargo / workspace-check',
              attempt: 1,
              started_at_ms: ts - 90_000,
              status: 'in_progress',
            },
          ],
          has_next_page: false,
          ...(this.githubSummaryOverride ?? {}),
        }
        return { op: 'git_hub_summary', summary: base }
      }

      case 'list_mcp_servers': {
        const list = req.workspace_scope_id
          ? this.mcpServers.filter(
              (s) => s.workspace_scope_id == null || s.workspace_scope_id === req.workspace_scope_id,
            )
          : this.mcpServers
        return { op: 'mcp_server_list', servers: list.map((s) => ({ ...s })) }
      }

      case 'list_skills': {
        const manifests = this.skillManifests.filter((m) => {
          if (m.scope.kind === 'workspace' && req.workspace_scope_id && m.scope.workspace_scope_id !== req.workspace_scope_id) {
            return false
          }
          return true
        })
        const bindings = req.bot_id
          ? this.skillBindings.filter((b) => b.target.kind === 'global' || (b.target.kind === 'bot' && b.target.bot_id === req.bot_id))
          : this.skillBindings
        return {
          op: 'skill_catalog',
          manifests: manifests.map((m) => ({ ...m })),
          bindings: bindings.map((b) => ({ ...b })),
        }
      }

      case 'get_upgrade_status':
        return {
          op: 'upgrade_status',
          status: { ...this.upgradeStatus },
        }

      case 'list_recovery_checkpoints':
        return {
          op: 'recovery_checkpoint_list',
          queue: this.buildRecoveryQueue(req.include_terminal),
        }

      case 'list_provider_presets':
        return {
          op: 'provider_preset_list',
          revision: 1,
          presets: this.providerPresets.map((p) => ({ ...p, example_models: [...p.example_models] })),
        }

      case 'list_services':
        return {
          op: 'service_list',
          services: this.services.map((s) => ({ ...s })),
        }

      case 'get_service': {
        const svc = this.services.find((s) => s.id === req.service_id)
        if (!svc) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Service ${req.service_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'service_detail', service: { ...svc } }
      }

      case 'fetch_service_models': {
        const svc = this.services.find((s) => s.id === req.service_or_draft_id)
        const preset = this.providerPresets.find((p) => p.id === svc?.preset_id)
        const modelIds = preset?.example_models ?? ['gpt-5', 'claude-sonnet-4-6']
        return {
          op: 'service_model_page',
          page: {
            revision: 1,
            models: makeDemoModelDescriptors(modelIds, svc?.brand_key ?? req.service_or_draft_id),
            next_cursor: null,
          },
        }
      }

      case 'list_agent_options': {
        const key = `${req.session_id ?? 'global'}:${req.bot_id}`
        const activeSelection = this.modelSelections.get(key) ?? null
        const backendOptions = this.backends.map((b) => ({
          backend_id: b.backend_id,
          display_name: b.display_name,
          brand_key: b.brand_key ?? b.backend_id,
          product_icon_key: b.product_icon_key ?? null,
          kind: b.kind,
          selectable: b.ui_status.primary === 'ready',
          unavailable_reason: b.ui_status.primary === 'ready' ? null : b.ui_status.primary,
          models:
            b.model_descriptors && b.model_descriptors.length > 0
              ? b.model_descriptors
              : makeDemoModelDescriptors(b.available_models, b.backend_id),
          capability_rev: 1,
        }))
        return {
          op: 'agent_options',
          options: {
            bot_id: req.bot_id,
            session_id: req.session_id ?? null,
            chain_rev: 1,
            options: backendOptions,
            active_selection: activeSelection,
          },
        }
      }

      case 'get_quota_windows':
        return {
          op: 'quota_windows',
          backend_id: req.backend_id ?? null,
          windows: this.quotaWindows
            .filter((w) => !req.backend_id || w.backend_id === req.backend_id)
            .map((w) => ({ ...w })),
          observed_at_ms: nowMs(),
        }

      case 'get_keep_awake':
        return {
          op: 'keep_awake',
          state: { ...this.keepAwakeState },
        }

      case 'check_backend_update':
        return {
          op: 'backend_update_list',
          updates: this.backendUpdates
            .filter((u) => !req.backend_id || u.backend_id === req.backend_id)
            .map((u) => ({ ...u, release_summary_lines: [...u.release_summary_lines] })),
        }

      case 'list_projects':
        return {
          op: 'project_list',
          projects: this.projects
            .filter((p) => req.include_archived || !p.archived)
            .map((p) => ({ ...p })),
        }

      case 'list_connectors':
        return {
          op: 'connector_list',
          connectors: this.connectors.map((c) => ({ ...c, scopes: [...c.scopes] })),
        }

      case 'list_look_around_suggestions':
        return {
          op: 'look_around_suggestion_list',
          suggestions: this.lookAroundSuggestions
            .filter((s) => (!req.bot_id || s.bot_id === req.bot_id) && (req.include_resolved || s.status === 'pending'))
            .map((s) => ({ ...s })),
        }

      case 'list_needs_you':
        return {
          op: 'needs_you_list',
          entries: this.needsYouEntries
            .filter((e) => !req.workspace_scope_id || e.workspace_scope_id === req.workspace_scope_id)
            .map((e) => ({ ...e })),
        }

      case 'get_turn_diff': {
        const diff = this.turnDiffs.get(req.session_id) ?? makeDemoTurnDiff(req.session_id, nowMs())
        this.turnDiffs.set(req.session_id, diff)
        return { op: 'turn_diff', diff: { ...diff } }
      }

      case 'list_workspace_files': {
        const prefix = req.rel_dir ? `${req.rel_dir.replace(/\/+$/, '')}/` : ''
        const seenDirs = new Set<string>()
        const entries: { rel_path: string; name: string; is_dir: boolean; size_bytes: number | null; git_status: string | null }[] = []
        for (const f of this.workspaceFiles) {
          if (prefix && !f.rel_path.startsWith(prefix)) continue
          const rest = prefix ? f.rel_path.slice(prefix.length) : f.rel_path
          const slash = rest.indexOf('/')
          if (slash >= 0) {
            const dirName = rest.slice(0, slash)
            const dirRel = prefix ? `${prefix}${dirName}` : dirName
            if (!seenDirs.has(dirRel)) {
              seenDirs.add(dirRel)
              entries.push({ rel_path: dirRel, name: dirName, is_dir: true, size_bytes: null, git_status: null })
            }
          } else {
            entries.push({
              rel_path: f.rel_path,
              name: rest,
              is_dir: false,
              size_bytes: f.content_utf8.length,
              git_status: f.git_status ?? null,
            })
          }
        }
        return {
          op: 'workspace_files',
          scope_id: req.scope_id,
          entries: req.max_entries ? entries.slice(0, req.max_entries) : entries,
        }
      }

      case 'read_workspace_file': {
        const found = this.workspaceFiles.find((f) => f.rel_path === req.rel_path)
        if (!found) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Workspace file ${req.rel_path} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const limit = req.max_bytes ?? 48 * 1024
        const truncated = found.content_utf8.length > limit
        const content = truncated ? found.content_utf8.slice(0, limit) : found.content_utf8
        return {
          op: 'workspace_file_content',
          file: {
            rel_path: found.rel_path,
            content_utf8: content,
            sha256: found.sha256,
            size_bytes: found.content_utf8.length,
            truncated,
          },
        }
      }

      default: {
        const w3Res = this.w3.handleQuery(req)
        if (w3Res) return w3Res
        // Fail-closed: reject unsupported/unknown query ops rather than falling off the switch.
        // Uses a narrow cast so TypeScript compiles cleanly both when all QueryRequest variants
        // are handled above (`never`) and when newer protocol unions add additional query ops.
        const op = (req as { op?: string }).op ?? 'unknown'
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported query op in DemoTransport: ${op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
    }
  }

  command(req: CommandRequest): Promise<CommandResponse> {
    return this.executeCommand(req)
  }

  private async executeCommand(req: CommandRequest): Promise<CommandResponse> {
    const ts = nowMs()
    switch (req.op) {
      case 'unbind_workspace': {
        if (this.rejectUnbindWorkspace) {
          throw new ProtocolErrorException(this.rejectUnbindWorkspace)
        }
        this.boundWorkspaces = this.boundWorkspaces.filter((w) => w.scope_id !== req.workspace_scope_id)
        for (const snap of this.sessions.values()) {
          if (snap.summary.workspace.kind !== 'unbound' && snap.summary.workspace.scope_id === req.workspace_scope_id) {
            const prev = snap.summary.workspace
            const next: WorkspaceScope = { kind: 'unbound' }
            snap.summary.workspace = next
            snap.summary.updated_at_ms = ts
            const seq = snap.head_seq + 1
            snap.head_seq = seq
            snap.summary.last_seq = seq
            snap.entries.push({
              seq,
              session_id: snap.summary.session_id,
              timestamp_ms: ts,
              kind: { kind: 'workspace_changed', previous: prev, current: next },
            })
          }
        }
        return { op: 'workspace_unbound', workspace_scope_id: req.workspace_scope_id }
      }

      case 'create_session': {
        const id = this.nextId('sess')
        const summary: SessionSummary = {
          session_id: id,
          host_id: LOCAL_HOST,
          title: req.title?.trim() || 'New Conversation',
          target: req.target,
          workspace: req.workspace,
          last_seq: 0,
          is_running: false,
          active_cua_state: null,
          created_at_ms: ts,
          updated_at_ms: ts,
          pinned: false,
          archived: false,
          is_instant: Boolean(req.is_instant),
          permission_mode: 'controlled_approval',
        }
        this.sessions.set(id, {
          summary,
          from_seq: 0,
          head_seq: 0,
          truncated: false,
          entries: [],
          active_turns: [],
          active_cua: null,
        })
        return { op: 'session_created', session: summary }
      }

      case 'bind_workspace':
      case 'switch_workspace': {
        const snap = this.requireSession(req.session_id)
        const prev = snap.summary.workspace
        if (req.workspace.kind !== 'unbound') {
          this.upsertBoundWorkspace(req.workspace)
        }
        snap.summary.workspace = req.workspace
        snap.summary.updated_at_ms = ts
        const seq = snap.head_seq + 1
        snap.head_seq = seq
        snap.summary.last_seq = seq
        snap.entries.push({
          seq,
          session_id: req.session_id,
          timestamp_ms: ts,
          kind: { kind: 'workspace_changed', previous: prev, current: req.workspace },
        })
        return { op: 'workspace_updated', session_id: req.session_id, workspace: req.workspace, seq }
      }

      case 'detach_workspace': {
        const snap = this.requireSession(req.session_id)
        const prev = snap.summary.workspace
        const next: WorkspaceScope = { kind: 'unbound' }
        snap.summary.workspace = next
        snap.summary.updated_at_ms = ts
        const seq = snap.head_seq + 1
        snap.head_seq = seq
        snap.summary.last_seq = seq
        snap.entries.push({
          seq,
          session_id: req.session_id,
          timestamp_ms: ts,
          kind: { kind: 'workspace_changed', previous: prev, current: next },
        })
        return { op: 'workspace_updated', session_id: req.session_id, workspace: next, seq }
      }

      case 'send_message': {
        const snap = this.requireSession(req.session_id)
        if (req.attachments.some((att) => att.kind === 'staged_asset')) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Inbound send_message.attachments must not contain staged_asset; pass attachment_tokens instead',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const consumedStaged =
          req.attachment_tokens && req.attachment_tokens.length > 0
            ? this.w3.consumeComposerTokens(req.session_id, req.attachment_tokens)
            : []
        const committedAttachments = [...req.attachments, ...consumedStaged]

        const userSeq = snap.head_seq + 1
        snap.head_seq = userSeq
        snap.summary.last_seq = userSeq
        snap.summary.updated_at_ms = ts
        if (snap.entries.length === 0 && req.text.trim()) {
          snap.summary.title = formatDraftTitle(req.text, 48)
        }
        snap.entries.push({
          seq: userSeq,
          session_id: req.session_id,
          timestamp_ms: ts,
          kind: {
            kind: 'user_message',
            text: req.text,
            attachments: committedAttachments,
            mentions: req.mentions,
            reply_to: req.reply_to ?? null,
          },
        })

        const replyTargetBot = req.reply_target?.kind === 'single_bot' ? req.reply_target.bot_id : null
        const botId =
          replyTargetBot ??
          req.mentions[0] ??
          (snap.summary.target.kind === 'direct_bot'
            ? snap.summary.target.bot_id
            : this.groups.find((g) => g.group_id === (snap.summary.target.kind === 'group_chat' ? snap.summary.target.group_id : ''))
                ?.member_bot_ids[0] ?? 'bot-architect')
        const routingRationale =
          snap.summary.target.kind === 'group_chat'
            ? req.reply_target?.kind === 'single_bot'
              ? `Direct target: @${this.bots.find((b) => b.bot_id === botId)?.display_name ?? botId}`
              : req.reply_target?.kind === 'all'
                ? 'Broadcast to all group members'
                : 'Smart routed by domain expertise'
            : null
        const turnId = this.nextId('turn')
        const backendId = req.override_backend_id ?? 'claude-code'
        const modelId = req.override_model_id ?? 'claude-sonnet-4-5'
        snap.summary.is_running = true

        this.streamDemoReply(snap, botId, turnId, backendId, modelId, req.text, routingRationale)

        return {
          op: 'message_accepted',
          session_id: req.session_id,
          user_entry_seq: userSeq,
          dispatched_turn_ids: [turnId],
        }
      }

      case 'cancel_turn': {
        const snap = this.requireSession(req.session_id)
        snap.summary.is_running = false
        this.emit((t) => t.kind === 'session_timeline' && t.session_id === req.session_id, {
          channel: 'session_delta',
          delta: {
            kind: 'turn_cancelled',
            session_id: req.session_id,
            turn_id: req.turn_id,
            bot_id: 'bot-architect',
            attempt_epoch: 1,
            seq: this.streamSeq + 1,
            cleanup: 'confirmed',
          },
        })
        return {
          op: 'turn_cancel_ack',
          session_id: req.session_id,
          turn_id: req.turn_id,
          cleanup: 'confirmed',
        }
      }

      case 'switch_turn_backend': {
        const snap = this.requireSession(req.session_id)
        const nextEpoch = req.policy === 'abort_and_handoff' ? 2 : null
        const traceSeq = snap.head_seq + 1
        snap.head_seq = traceSeq
        snap.summary.last_seq = traceSeq
        const trace = {
          session_id: req.session_id,
          turn_id: req.turn_id ?? this.nextId('turn'),
          bot_id: req.bot_id,
          from_attempt_epoch: 1,
          to_attempt_epoch: nextEpoch ?? 1,
          from_backend_id: 'claude-code',
          from_model_id: 'claude-sonnet-4-5',
          to_backend_id: req.target_backend_id,
          to_model_id: req.target_model_id,
          reason: 'manual_switch' as const,
          handoff_used: req.policy === 'abort_and_handoff',
          synced_through_seq: traceSeq - 1,
          timestamp_ms: ts,
          summary: `Switched to ${req.target_backend_id} (${req.target_model_id})`,
        }
        snap.entries.push({
          seq: traceSeq,
          session_id: req.session_id,
          timestamp_ms: ts,
          kind: { kind: 'switchover_notice', trace },
        })
        this.emit((t) => t.kind === 'session_timeline' && t.session_id === req.session_id, {
          channel: 'session_delta',
          delta: { kind: 'switchover', seq: traceSeq, trace },
        })
        return {
          op: 'turn_backend_switched',
          session_id: req.session_id,
          bot_id: req.bot_id,
          new_attempt_epoch: nextEpoch,
          applied_policy: req.policy,
        }
      }

      case 'upsert_bot': {
        const existingIdx = req.bot_id ? this.bots.findIndex((b) => b.bot_id === req.bot_id) : -1
        if (existingIdx >= 0) {
          const prev = this.bots[existingIdx]
          const updated: Bot = {
            ...prev,
            display_name: req.display_name,
            color_token: req.color_token,
            fallback_chain_id: req.fallback_chain_id,
            tool_permissions: req.tool_permissions,
            // #232 e2697: preserve existing default_workspace_id when omitted/undefined on edit
            default_workspace_id:
              req.default_workspace_id !== undefined ? req.default_workspace_id : prev.default_workspace_id,
            capability_overrides:
              req.capability_overrides !== undefined && req.capability_overrides !== null
                ? req.capability_overrides
                : prev.capability_overrides,
            look_around:
              req.look_around !== undefined && req.look_around !== null ? req.look_around : prev.look_around,
            soul: {
              markdown: req.soul_markdown,
              soul_rev: prev.soul.soul_rev + 1,
              estimated_tokens: estimateTokens(req.soul_markdown),
              updated_at_ms: ts,
            },
            updated_at_ms: ts,
          }
          this.bots[existingIdx] = updated
          return { op: 'bot_saved', bot: updated }
        }
        const bot: Bot = {
          bot_id: req.bot_id ?? this.nextId('bot'),
          display_name: req.display_name,
          color_token: req.color_token,
          soul: {
            markdown: req.soul_markdown,
            soul_rev: 1,
            estimated_tokens: estimateTokens(req.soul_markdown),
            updated_at_ms: ts,
          },
          fallback_chain_id: req.fallback_chain_id,
          tool_permissions: req.tool_permissions,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.bots.push(bot)
        return { op: 'bot_saved', bot }
      }

      case 'delete_bot': {
        this.bots = this.bots.filter((b) => b.bot_id !== req.bot_id)
        return { op: 'bot_deleted', bot_id: req.bot_id }
      }

      case 'update_bot_soul': {
        const bot = this.bots.find((b) => b.bot_id === req.bot_id)
        if (!bot) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Bot ${req.bot_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (bot.soul.soul_rev !== req.expected_soul_rev) {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: `Soul revision mismatch (expected ${req.expected_soul_rev}, current ${bot.soul.soul_rev})`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        bot.soul = {
          markdown: req.markdown,
          soul_rev: bot.soul.soul_rev + 1,
          estimated_tokens: estimateTokens(req.markdown),
          updated_at_ms: ts,
        }
        bot.updated_at_ms = ts
        return { op: 'bot_soul_updated', bot_id: bot.bot_id, soul: { ...bot.soul } }
      }

      case 'polish_bot_soul': {
        const bot = this.bots.find((b) => b.bot_id === req.bot_id)
        if (!bot) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Bot ${req.bot_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const before = bot.soul.estimated_tokens
        const proposed =
          req.mode.kind === 'condense'
            ? `# ${bot.display_name}\n\n- Keep changes minimal and verifiable.\n- Surface risks and edge cases clearly.`
            : `${bot.soul.markdown.trim()}\n\n## Guardrails\n- Prefer explicit contracts over implicit conventions.\n- Never guess when verification is cheap.`
        const after = estimateTokens(proposed)
        return {
          op: 'bot_soul_polished',
          result: {
            bot_id: bot.bot_id,
            base_soul_rev: bot.soul.soul_rev,
            proposed_markdown: proposed,
            diff_preview: `- ${before} tokens\n+ ${after} tokens (${req.mode.kind})`,
            estimated_tokens_before: before,
            estimated_tokens_after: after,
          },
        }
      }

      case 'upsert_group': {
        const idx = req.group_id ? this.groups.findIndex((g) => g.group_id === req.group_id) : -1
        if (idx >= 0) {
          const updated: Group = {
            ...this.groups[idx],
            display_name: req.display_name,
            color_token: req.color_token,
            member_bot_ids: [...req.member_bot_ids],
            policy: req.policy,
            updated_at_ms: ts,
          }
          this.groups[idx] = updated
          return { op: 'group_saved', group: updated }
        }
        const group: Group = {
          group_id: req.group_id ?? this.nextId('group'),
          display_name: req.display_name,
          color_token: req.color_token,
          member_bot_ids: [...req.member_bot_ids],
          policy: req.policy,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.groups.push(group)
        return { op: 'group_saved', group }
      }

      case 'delete_group': {
        this.groups = this.groups.filter((g) => g.group_id !== req.group_id)
        return { op: 'group_deleted', group_id: req.group_id }
      }

      case 'upsert_fallback_chain': {
        const idx = req.chain_id ? this.fallbackChains.findIndex((c) => c.chain_id === req.chain_id) : -1
        if (idx >= 0) {
          const updated: FallbackChain = {
            ...this.fallbackChains[idx],
            name: req.name,
            shared: req.shared,
            slots: req.slots.map((s) => ({ ...s })),
            updated_at_ms: ts,
          }
          this.fallbackChains[idx] = updated
          return { op: 'fallback_chain_saved', chain: updated }
        }
        const created: FallbackChain = {
          chain_id: req.chain_id ?? this.nextId('chain'),
          name: req.name,
          shared: req.shared,
          slots: req.slots.map((s) => ({ ...s })),
          updated_at_ms: ts,
        }
        this.fallbackChains.push(created)
        return { op: 'fallback_chain_saved', chain: created }
      }

      case 'delete_fallback_chain': {
        this.fallbackChains = this.fallbackChains.filter((c) => c.chain_id !== req.chain_id)
        return { op: 'fallback_chain_deleted', chain_id: req.chain_id }
      }

      case 'start_compose_draft': {
        const draftId = this.nextId('draft')
        const wantsGroup =
          req.request.preferred_kind === 'group'
            ? true
            : req.request.preferred_kind === 'bot'
              ? false
              : /group|squad|team|群|チーム|equipo|équipe/i.test(req.request.prompt)
        const wantsThreeMembers =
          wantsGroup && /\b3\b|three|三位|三名|三人|3\s*(members?|bots?|位|名|人|miembros|membres|membros)/i.test(req.request.prompt)
        const cleanTitle = formatDraftTitle(req.request.prompt, 48)
        const readyCount = this.backends.filter((b) => b.ui_status.primary === 'ready').length
        const draftBots = wantsGroup
          ? [
              {
                temp_id: 'tmp-bot-1',
                display_name: `${cleanTitle} Lead`,
                color_token: 'c5',
                soul_markdown: `# ${cleanTitle} Lead\n\nGoal: ${req.request.prompt.trim()}\n\n- Break down tasks and coordinate specialists.`,
                recommended_slots: [
                  {
                    backend_id: 'claude-code',
                    model_id: 'claude-sonnet-4-5',
                    effort: 'high',
                    permission_profile: 'standard_workspace',
                    health: { kind: 'ready' as const },
                  },
                  {
                    backend_id: 'codex-acp',
                    model_id: 'gpt-5-codex',
                    effort: 'medium',
                    permission_profile: 'standard_workspace',
                    health: { kind: 'ready' as const },
                  },
                ],
                tool_permissions: { kind: 'standard_workspace' as const },
              },
              ...(wantsThreeMembers
                ? [
                    {
                      temp_id: 'tmp-bot-2',
                      display_name: `${cleanTitle} Builder`,
                      color_token: 'c3',
                      soul_markdown: `# ${cleanTitle} Builder\n\nGoal: Implement and iterate cleanly for ${req.request.prompt.trim()}.`,
                      recommended_slots: [
                        {
                          backend_id: 'claude-code',
                          model_id: 'claude-sonnet-4-5',
                          effort: 'medium',
                          permission_profile: 'standard_workspace',
                          health: { kind: 'ready' as const },
                        },
                      ],
                      tool_permissions: { kind: 'standard_workspace' as const },
                    },
                  ]
                : []),
              {
                temp_id: wantsThreeMembers ? 'tmp-bot-3' : 'tmp-bot-2',
                display_name: `${cleanTitle} Reviewer`,
                color_token: 'c4',
                soul_markdown: `# ${cleanTitle} Reviewer\n\nGoal: Verify outputs, edge cases, and quality for ${req.request.prompt.trim()}.`,
                recommended_slots: [
                  {
                    backend_id: 'codex-acp',
                    model_id: 'gpt-5-codex',
                    effort: 'medium',
                    permission_profile: 'read_only',
                    health: { kind: 'ready' as const },
                  },
                ],
                tool_permissions: { kind: 'read_only' as const },
              },
            ]
          : [
              {
                temp_id: 'tmp-bot-1',
                display_name: cleanTitle,
                color_token: 'c5',
                soul_markdown: `# ${cleanTitle}\n\nGoal: ${req.request.prompt.trim()}\n\n- Keep execution concise and deterministic.`,
                recommended_slots: [
                  {
                    backend_id: 'claude-code',
                    model_id: 'claude-sonnet-4-5',
                    effort: 'high',
                    permission_profile: 'standard_workspace',
                    health: { kind: 'ready' as const },
                  },
                  {
                    backend_id: 'codex-acp',
                    model_id: 'gpt-5-codex',
                    effort: 'medium',
                    permission_profile: 'standard_workspace',
                    health: { kind: 'ready' as const },
                  },
                ],
                tool_permissions: { kind: 'standard_workspace' as const },
              },
            ]
        const partial: AssemblyDraft = {
          draft_id: draftId,
          kind: wantsGroup ? 'group' : 'bot',
          bots: draftBots,
          group: wantsGroup
            ? {
                display_name: cleanTitle,
                color_token: 'c6',
                policy: {
                  routing_mode: { kind: 'smart_route', max_active_bots: 2 },
                  max_bot_hops: 3,
                },
                member_temp_ids: draftBots.map((b) => b.temp_id),
              }
            : null,
          rationale: `Matched ${readyCount} ready local engine(s) with ordered failover.`,
          ready_backend_count: readyCount,
          complete: false,
        }
        const finalDraft: AssemblyDraft = { ...partial, complete: true }
        this.drafts.set(draftId, finalDraft)

        if (!this.composeDraftManualMode) {
          this.schedule(() => {
            if (this.cancelledDraftIds.has(draftId)) return
            this.emit((t) => t.kind === 'compose_draft' && t.draft_id === draftId, {
              channel: 'compose_draft',
              event: { kind: 'draft_delta', draft_id: draftId, seq: 1, partial },
            })
            this.schedule(() => {
              if (this.cancelledDraftIds.has(draftId)) return
              this.emit((t) => t.kind === 'compose_draft' && t.draft_id === draftId, {
                channel: 'compose_draft',
                event: { kind: 'draft_ready', draft_id: draftId, seq: 2, draft: finalDraft },
              })
            }, this.streamDelayMs)
          }, this.streamDelayMs)
        }

        return { op: 'compose_draft_started', draft_id: draftId }
      }

      case 'cancel_composer_draft': {
        if (this.rejectCancelComposeDraft) {
          throw new ProtocolErrorException(this.rejectCancelComposeDraft)
        }
        const draftId = req.draft_id
        this.cancelledDraftIds.add(draftId)
        this.drafts.delete(draftId)

        const emitCancelled = () => {
          this.emit((t) => t.kind === 'compose_draft' && t.draft_id === draftId, {
            channel: 'compose_draft',
            event: {
              kind: 'draft_failed',
              draft_id: draftId,
              seq: this.streamSeq + 1,
              error: {
                code: 'user_cancelled',
                message: 'Compose draft cancelled by user',
                retryable: false,
                recovery_action: { kind: 'none' },
              },
            },
          })
        }

        if (this.cancelDraftEmitOrder === 'before_ack') {
          emitCancelled()
        } else if (this.cancelDraftEmitOrder === 'after_ack') {
          this.schedule(emitCancelled, 0)
        }

        return { op: 'composer_draft_cancelled', draft_id: draftId }
      }

      case 'confirm_compose_draft': {
        const { edited_draft, start_session } = req.request
        const createdBots: Bot[] = []
        const tempToReal = new Map<string, BotId>()
        for (const bd of edited_draft.bots) {
          const chainId = this.nextId('chain')
          this.fallbackChains.push({
            chain_id: chainId,
            name: `${bd.display_name} Chain`,
            shared: false,
            slots: bd.recommended_slots,
            updated_at_ms: ts,
          })
          const botId = this.nextId('bot')
          const bot: Bot = {
            bot_id: botId,
            display_name: bd.display_name,
            color_token: bd.color_token,
            soul: {
              markdown: bd.soul_markdown,
              soul_rev: 1,
              estimated_tokens: estimateTokens(bd.soul_markdown),
              updated_at_ms: ts,
            },
            fallback_chain_id: chainId,
            tool_permissions: bd.tool_permissions,
            created_at_ms: ts,
            updated_at_ms: ts,
          }
          this.bots.push(bot)
          createdBots.push(bot)
          tempToReal.set(bd.temp_id, botId)
        }

        let createdGroup: Group | null = null
        if (edited_draft.group) {
          const groupId = this.nextId('group')
          createdGroup = {
            group_id: groupId,
            display_name: edited_draft.group.display_name,
            color_token: edited_draft.group.color_token,
            member_bot_ids: edited_draft.group.member_temp_ids
              .map((tid) => tempToReal.get(tid))
              .filter((id): id is BotId => Boolean(id)),
            policy: edited_draft.group.policy,
            created_at_ms: ts,
            updated_at_ms: ts,
          }
          this.groups.push(createdGroup)
        }

        let startedSession: SessionSummary | null = null
        if (start_session) {
          const sessId = this.nextId('sess')
          startedSession = {
            session_id: sessId,
            host_id: LOCAL_HOST,
            title: createdGroup?.display_name ?? createdBots[0]?.display_name ?? 'New Conversation',
            target: createdGroup
              ? { kind: 'group_chat', group_id: createdGroup.group_id }
              : { kind: 'direct_bot', bot_id: createdBots[0]?.bot_id ?? 'bot-architect' },
            workspace: { kind: 'unbound' },
            last_seq: 0,
            is_running: false,
            active_cua_state: null,
            created_at_ms: ts,
            updated_at_ms: ts,
          }
          this.sessions.set(sessId, {
            summary: startedSession,
            from_seq: 0,
            head_seq: 0,
            truncated: false,
            entries: [],
            active_turns: [],
            active_cua: null,
          })
        }

        return {
          op: 'compose_draft_confirmed',
          created_bots: createdBots,
          created_group: createdGroup,
          started_session: startedSession,
        }
      }

      case 'upsert_memory': {
        const idx = req.memory_id ? this.memories.findIndex((m) => m.memory_id === req.memory_id) : -1
        if (idx >= 0) {
          const updated: MemoryEntry = {
            ...this.memories[idx],
            scope: req.scope,
            kind: req.kind,
            content: req.content,
            pinned: req.pinned,
            updated_at_ms: ts,
          }
          this.memories[idx] = updated
          return { op: 'memory_saved', entry: updated }
        }
        const created: MemoryEntry = {
          memory_id: req.memory_id ?? this.nextId('mem'),
          scope: req.scope,
          kind: req.kind,
          source: 'manual',
          content: req.content,
          provenance: 'Edited by user',
          confidence: 1,
          pinned: req.pinned,
          supersedes: null,
          tombstoned_at_ms: null,
          undo_deadline_ms: null,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.memories.unshift(created)
        return { op: 'memory_saved', entry: created }
      }

      case 'set_memory_pinned': {
        const entry = this.requireMemory(req.memory_id)
        entry.pinned = req.pinned
        entry.updated_at_ms = ts
        return { op: 'memory_saved', entry: { ...entry } }
      }

      case 'delete_memory': {
        const entry = this.requireMemory(req.memory_id)
        entry.tombstoned_at_ms = ts
        entry.undo_deadline_ms = ts + MEMORY_UNDO_WINDOW_MS
        return {
          op: 'memory_deleted',
          result: {
            memory_id: entry.memory_id,
            tombstoned_at_ms: ts,
            undo_window_ms: MEMORY_UNDO_WINDOW_MS,
          },
        }
      }

      case 'undo_delete_memory': {
        const entry = this.requireMemory(req.memory_id)
        entry.tombstoned_at_ms = null
        entry.undo_deadline_ms = null
        entry.updated_at_ms = ts
        return { op: 'memory_restored', entry: { ...entry } }
      }

      case 'probe_all_backends': {
        this.backends = this.backends.map((b) => ({
          ...b,
          orthogonal: { ...b.orthogonal, inspected_at_ms: ts },
        }))
        for (const b of this.backends) {
          this.emit((t) => t.kind === 'backend_status', {
            channel: 'backend_updated',
            backend: { ...b },
          })
        }
        return { op: 'backends_probed', backends: this.backends.map((b) => ({ ...b })), probed_at_ms: ts }
      }

      case 'guide_backend': {
        if (this.rejectGuideBackend) {
          throw new ProtocolErrorException(this.rejectGuideBackend)
        }
        const backend = this.requireBackend(req.backend_id)
        switch (req.action.kind) {
          case 'request_install_plan':
            return {
              op: 'backend_guide_result',
              result: {
                kind: 'install_plan_ready',
                plan: {
                  plan_id: `plan-${backend.backend_id}`,
                  backend_id: backend.backend_id,
                  official_source_url: `https://docs.hexagon.local/install/${backend.backend_id}`,
                  expected_version: 'latest',
                  target_dir: '/opt/homebrew/bin',
                  display_command: `brew install ${backend.backend_id}`,
                  signature_verification_hint: 'Verify SHA-256 checksum & Apple notarization before executing',
                  requires_user_confirmation: true,
                },
              },
            }
          case 'confirm_install':
            backend.ui_status = { primary: 'ready', sub_badges: [], cooling_down_until_ms: null }
            backend.orthogonal = {
              ...backend.orthogonal,
              installation: {
                kind: 'available',
                resolved_path: `/opt/homebrew/bin/${backend.backend_id}`,
                version: '1.0.0',
                binary_fingerprint: '0'.repeat(64),
              },
              auth: 'authenticated',
              protocol: { kind: backend.kind === 'acp' ? 'acp' : 'cli' },
              inspected_at_ms: ts,
            }
            this.emit((t) => t.kind === 'backend_status', { channel: 'backend_updated', backend: { ...backend } })
            return {
              op: 'backend_guide_result',
              result: { kind: 'install_started', backend_id: backend.backend_id, run_ref_id: this.nextId('inst') },
            }
          case 'start_oauth_login':
            backend.orthogonal = { ...backend.orthogonal, auth: 'authenticated', inspected_at_ms: ts }
            backend.ui_status = { primary: 'ready', sub_badges: [], cooling_down_until_ms: null }
            this.emit((t) => t.kind === 'backend_status', { channel: 'backend_updated', backend: { ...backend } })
            return {
              op: 'backend_guide_result',
              result: {
                kind: 'oauth_browser_launched',
                backend_id: backend.backend_id,
                challenge_id: this.nextId('oauth'),
              },
            }
          case 'start_pty_login':
            return {
              op: 'backend_guide_result',
              result: {
                kind: 'pty_login_opened',
                backend_id: backend.backend_id,
                pty_session_id: this.nextId('pty'),
              },
            }
          case 'open_keychain_prompt':
            return {
              op: 'backend_guide_result',
              result: {
                kind: 'keychain_enrollment_required',
                backend_id: backend.backend_id,
                keychain_service: req.action.service_label,
                account_hint: backend.display_name,
              },
            }
          case 'pin_binary_path':
            backend.orthogonal = {
              ...backend.orthogonal,
              installation: {
                kind: 'available',
                resolved_path: req.action.binary_path,
                version: '2.1.0',
                binary_fingerprint: 'f'.repeat(64),
              },
              protocol: { kind: 'cli' },
              inspected_at_ms: ts,
            }
            backend.ui_status = {
              primary: backend.orthogonal.auth === 'authenticated' ? 'ready' : 'unauthenticated',
              sub_badges: [],
              cooling_down_until_ms: null,
            }
            this.emit((t) => t.kind === 'backend_status', { channel: 'backend_updated', backend: { ...backend } })
            return {
              op: 'backend_guide_result',
              result: {
                kind: 'binary_path_pinned',
                backend_id: backend.backend_id,
                resolved_path: req.action.binary_path,
              },
            }
        }
      }

      case 'bind_backend_credential': {
        if (this.rejectBindCredential) {
          throw new ProtocolErrorException(this.rejectBindCredential)
        }
        const backend = this.requireBackend(req.backend_id)
        backend.credential_handle_id = req.credential_handle_id
        backend.orthogonal = { ...backend.orthogonal, auth: 'authenticated', inspected_at_ms: ts }
        backend.ui_status = { primary: 'ready', sub_badges: [], cooling_down_until_ms: null }
        this.emit((t) => t.kind === 'backend_status', { channel: 'backend_updated', backend: { ...backend } })
        return {
          op: 'backend_credential_bound',
          backend_id: backend.backend_id,
          credential_handle_id: req.credential_handle_id,
        }
      }

      case 'emergency_stop_cua': {
        if (this.rejectEmergencyStop) {
          throw new ProtocolErrorException(this.rejectEmergencyStop)
        }
        const ov = this.emergencyStopAckOverride
        const outcome = ov?.outcome ?? 'stopped'
        const scope =
          ov?.scope ?? (req.session_id ? 'session_only' : 'local_cua_and_browser_write_leases')

        // Fail-closed: NEVER alter running CUA state unless outcome === 'stopped'!
        if (outcome === 'rejected') {
          return {
            op: 'cua_emergency_stopped',
            ack: {
              session_id: ov?.session_id ?? req.session_id ?? this.cuaRun?.session_id ?? null,
              cua_run_id: ov?.cua_run_id ?? this.cuaRun?.cua_run_id ?? null,
              outcome: 'rejected',
              scope,
              affected_run_count: ov?.affected_run_count ?? 0,
              frozen_within_ms: ov?.frozen_within_ms ?? 0,
              state: ov?.state ?? this.cuaRun?.state ?? 'idle',
              cleanup: ov?.cleanup ?? 'unknown',
              reason: ov?.reason ?? 'Emergency stop rejected by daemon policy',
            },
          }
        }

        if (outcome === 'draining' || outcome === 'quarantined') {
          return {
            op: 'cua_emergency_stopped',
            ack: {
              session_id: ov?.session_id ?? req.session_id ?? this.cuaRun?.session_id ?? null,
              cua_run_id: ov?.cua_run_id ?? this.cuaRun?.cua_run_id ?? null,
              outcome,
              scope,
              affected_run_count: ov?.affected_run_count ?? (this.cuaRun ? 1 : 0),
              frozen_within_ms: ov?.frozen_within_ms ?? 42,
              state: ov?.state ?? this.cuaRun?.state ?? 'running_background',
              cleanup: ov?.cleanup ?? (outcome === 'quarantined' ? 'partial' : 'unknown'),
              reason:
                ov?.reason ??
                (outcome === 'quarantined'
                  ? 'Partial cleanup detected — quarantined for manual verification'
                  : 'Draining active CUA write leases'),
            },
          }
        }

        // Only confirmed `stopped` transitions CUA run into paused_for_decision / aborted.
        const nextState = ov?.state ?? 'paused_for_decision'
        if (this.cuaRun) {
          this.cuaRun = {
            ...this.cuaRun,
            state: nextState,
            status_summary: 'Frozen by emergency stop — awaiting decision',
            decision_prompt:
              nextState === 'paused_for_decision'
                ? 'Resume, take over manually, or terminate this CUA task.'
                : null,
            updated_at_ms: ts,
          }
          this.setCuaSnapshot(this.cuaRun)
        }
        return {
          op: 'cua_emergency_stopped',
          ack: {
            session_id: ov?.session_id ?? req.session_id ?? this.cuaRun?.session_id ?? null,
            cua_run_id: ov?.cua_run_id ?? this.cuaRun?.cua_run_id ?? null,
            outcome: 'stopped',
            scope,
            affected_run_count: ov?.affected_run_count ?? (this.cuaRun ? 1 : 0),
            frozen_within_ms: ov?.frozen_within_ms ?? 42,
            state: this.cuaRun?.state ?? nextState,
            cleanup: ov?.cleanup ?? 'confirmed',
            reason: ov?.reason ?? null,
          },
        }
      }

      case 'control_cua_run': {
        if (!this.cuaRun || this.cuaRun.cua_run_id !== req.cua_run_id) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `CUA run ${req.cua_run_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const nextState =
          req.action === 'resume' || req.action === 'hand_back_to_agent'
            ? 'running_background'
            : req.action === 'take_over'
              ? 'human_takeover'
              : 'aborted'
        this.cuaRun = {
          ...this.cuaRun,
          state: nextState,
          status_summary:
            nextState === 'running_background'
              ? 'Running non-preemptively in background'
              : nextState === 'human_takeover'
                ? 'Human takeover active — Agent paused'
                : 'CUA run terminated by user',
          decision_prompt: null,
          updated_at_ms: ts,
        }
        this.setCuaSnapshot(this.cuaRun)
        return { op: 'cua_control_ack', snapshot: this.cuaRun }
      }

      case 'ack_cua_shortcut_ready': {
        // Desktop shell owns CUA shortcut ACK; included for CommandRequest exhaustiveness only.
        return {
          op: 'cua_shortcut_acked',
          instance_epoch: req.instance_epoch,
          request_id: req.request_id,
          registered: req.registered,
        }
      }

      case 'set_debug_logging': {
        this.debugLogStatus = {
          ...this.debugLogStatus,
          enabled: req.enabled,
        }
        return { op: 'debug_logging_updated', enabled: req.enabled }
      }

      case 'export_debug_bundle': {
        const scopeId = req.workspace_scope_id ?? null
        const targetWs = scopeId
          ? this.debugLogStatus.workspaces.find((w) => w.workspace_scope_id === scopeId)
          : null
        const sourceBytes = targetWs ? targetWs.bytes : this.debugLogStatus.total_bytes
        const bytes =
          sourceBytes === 0
            ? 0
            : targetWs
              ? Math.max(1024, Math.round(sourceBytes * 0.4))
              : Math.max(2048, Math.round(sourceBytes * 0.4))
        const suffix = targetWs ? targetWs.workspace_scope_id.slice(0, 16) : 'all'
        return {
          op: 'debug_bundle_exported',
          archive_path: `/tmp/hexagon-debug-${suffix}-redacted.tar.gz`,
          bytes,
          redacted: true,
        }
      }

      case 'clear_debug_logs': {
        const scopeId = req.workspace_scope_id ?? null
        if (scopeId) {
          const targetWs = this.debugLogStatus.workspaces.find((w) => w.workspace_scope_id === scopeId)
          const freed = targetWs?.bytes ?? 0
          this.debugLogStatus = {
            ...this.debugLogStatus,
            workspaces: this.debugLogStatus.workspaces.filter((w) => w.workspace_scope_id !== scopeId),
          }
          this.debugLogStatus.total_bytes =
            this.debugLogStatus.global_bytes +
            this.debugLogStatus.workspaces.reduce((sum, w) => sum + w.bytes, 0)
          return { op: 'debug_logs_cleared', freed_bytes: freed }
        }
        const freed = this.debugLogStatus.total_bytes
        this.debugLogStatus = {
          ...this.debugLogStatus,
          total_bytes: 0,
          global_bytes: 0,
          workspaces: [],
        }
        return { op: 'debug_logs_cleared', freed_bytes: freed }
      }

      case 'open_browser_session': {
        if (req.viewport && browserPhysicalPixels(req.viewport) > MAX_BROWSER_PHYSICAL_PIXELS) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Browser viewport exceeds 4,000,000 physical pixel limit',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const bs = this.ensureDemoBrowserSession(req.session_id, req.viewport)
        if (req.viewport) bs.viewport = { ...req.viewport }
        bs.state = 'ready'
        bs.frameSeq += 1
        const frame = this.buildBrowserFrame(bs, ts)
        this.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
          channel: 'browser_status',
          event: {
            session_id: req.session_id,
            state: 'ready',
            latest_frame: frame,
            cleanup: null,
            reason: null,
            updated_at_ms: ts,
          },
        })
        return {
          op: 'browser_session_opened',
          session_id: req.session_id,
          state: 'ready',
          viewport: { ...bs.viewport },
        }
      }

      case 'close_browser_session': {
        const bs = this.browserSessions.get(req.session_id)
        if (bs) {
          bs.state = 'closed'
          bs.latestFrame = null
        }
        this.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
          channel: 'browser_status',
          event: {
            session_id: req.session_id,
            state: 'closed',
            latest_frame: null,
            cleanup: 'confirmed',
            reason: null,
            updated_at_ms: ts,
          },
        })
        return {
          op: 'browser_session_closed',
          session_id: req.session_id,
          state: 'closed',
          cleanup: 'confirmed',
        }
      }

      case 'navigate_browser': {
        const bs = this.ensureDemoBrowserSession(req.session_id)
        bs.state = 'ready'
        if (req.action.kind === 'navigate') {
          const nextUrl = req.action.url.trim() || DEMO_DEFAULT_BROWSER_URL
          bs.history = [...bs.history.slice(0, bs.historyIdx + 1), nextUrl]
          bs.historyIdx = bs.history.length - 1
          bs.url = nextUrl
          bs.docEpoch += 1
        } else if (req.action.kind === 'back' && bs.historyIdx > 0) {
          bs.historyIdx -= 1
          bs.url = bs.history[bs.historyIdx]
          bs.docEpoch += 1
        } else if (req.action.kind === 'forward' && bs.historyIdx < bs.history.length - 1) {
          bs.historyIdx += 1
          bs.url = bs.history[bs.historyIdx]
          bs.docEpoch += 1
        } else if (req.action.kind === 'reload') {
          bs.docEpoch += 1
        } else if (req.action.kind === 'set_viewport') {
          if (browserPhysicalPixels(req.action.viewport) > MAX_BROWSER_PHYSICAL_PIXELS) {
            throw new ProtocolErrorException({
              code: 'validation_failed',
              message: 'Browser viewport exceeds 4,000,000 physical pixel limit',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          bs.viewport = { ...req.action.viewport }
        }
        bs.frameSeq += 1
        const frame = this.buildBrowserFrame(bs, ts)
        this.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
          channel: 'browser_status',
          event: {
            session_id: req.session_id,
            state: 'ready',
            latest_frame: frame,
            cleanup: null,
            reason: null,
            updated_at_ms: ts,
          },
        })
        return {
          op: 'browser_navigated',
          session_id: req.session_id,
          viewport: { ...bs.viewport },
          outcome_unknown: false,
        }
      }

      case 'capture_browser_frame': {
        const bs = this.ensureDemoBrowserSession(req.session_id)
        bs.state = 'ready'
        bs.frameSeq += 1
        const frame = this.buildBrowserFrame(bs, ts)
        this.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
          channel: 'browser_status',
          event: {
            session_id: req.session_id,
            state: 'ready',
            latest_frame: frame,
            cleanup: null,
            reason: null,
            updated_at_ms: ts,
          },
        })
        return { op: 'browser_frame_captured', frame }
      }

      case 'annotate_browser_element': {
        const bs = this.ensureDemoBrowserSession(req.session_id)
        const px = Math.floor(req.point.x ?? 64)
        const py = Math.floor(req.point.y ?? 120)
        const matched =
          py < 105
            ? {
                tag: 'input',
                role: 'textbox',
                name: 'Receipt Email Field',
                selector: 'input#billing-email',
                snippet: '<input id="billing-email" type="email" aria-invalid="true" />',
                bbox: { x: 48, y: 64, width: 260, height: 34 },
              }
            : py < 170
              ? {
                  tag: 'button',
                  role: 'button',
                  name: 'Primary Checkout CTA',
                  selector: 'button[data-testid="checkout-submit"]',
                  snippet: '<button data-testid="checkout-submit" class="btn-primary">Pay $42.00</button>',
                  bbox: { x: 48, y: 120, width: 180, height: 38 },
                }
              : {
                  tag: 'div',
                  role: 'alert',
                  name: 'Payment Validation Alert',
                  selector: 'div[role="alert"].checkout-err',
                  snippet: '<div role="alert" class="checkout-err">HTTP 422: coupon code expired</div>',
                  bbox: { x: 48, y: 184, width: 320, height: 42 },
                }
        const draft: BrowserAnnotationDraft = {
          trust: 'untrusted_web_content',
          annotation: {
            trust: 'untrusted_web_content',
            url: bs.url,
            css_selector: matched.selector,
            fallback_locator: matched.name,
            dom_snippet: matched.snippet,
            bbox: matched.bbox,
            viewport_dpr: bs.viewport.dpr_milli / 1000,
            cropped_png_ref: null,
            user_note: req.user_note.trim() || matched.name,
            document_epoch: req.frame_id.document_epoch,
            frame_seq: req.frame_id.sequence,
          },
          frame_id: req.frame_id,
          timestamp_ms: ts,
          page_x: px,
          page_y: py,
          tag: matched.tag,
          attributes: [
            { name: 'role', value: matched.role },
            { name: 'data-origin', value: extractSafeOrigin(bs.url) },
          ],
          role: matched.role,
          name: matched.name,
          requires_human_confirmation: true,
        }
        return { op: 'browser_element_annotated', draft }
      }

      case 'dispatch_browser_input': {
        const bs = this.ensureDemoBrowserSession(req.session_id)
        bs.frameSeq += 1
        const frame = this.buildBrowserFrame(bs, ts)
        this.emit((t) => t.kind === 'browser_status' && t.session_id === req.session_id, {
          channel: 'browser_status',
          event: {
            session_id: req.session_id,
            state: 'ready',
            latest_frame: frame,
            cleanup: null,
            reason: null,
            updated_at_ms: ts,
          },
        })
        return {
          op: 'browser_input_dispatched',
          session_id: req.session_id,
          frame_id: req.action.frame_id,
          dispatched: true,
          outcome_unknown: false,
        }
      }

      case 'create_managed_worktree': {
        const branch = req.branch_name.trim()
        if (!branch) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Branch name cannot be empty',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const wt: WorktreeSummary = {
          worktree_id: this.nextId('wt'),
          workspace_scope_id: req.workspace_scope_id,
          kind: 'managed_worktree',
          branch_name: branch,
          head_oid: '0ff1b21',
          display_label: `worktree · ${branch}`,
          lifecycle: { kind: 'active' },
          active_turn_count: 0,
          destructive_git_blocked: false,
          active_leases: [],
          account_scope: req.account_scope ?? { host: 'github.com', account_id: 'hexagon-org' },
        }
        this.worktrees.push(wt)
        return { op: 'worktree_created', worktree: { ...wt } }
      }

      case 'switch_worktree_branch': {
        const wt = this.worktrees.find((w) => w.worktree_id === req.worktree_id)
        if (!wt) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Worktree ${req.worktree_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (wt.destructive_git_blocked || wt.active_turn_count > 0) {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'Cannot switch branch while an active turn holds this worktree',
            retryable: true,
            recovery_action: { kind: 'retry' },
          })
        }
        wt.branch_name = req.branch_name.trim() || wt.branch_name
        wt.display_label =
          wt.kind === 'shared_checkout'
            ? `hexagon-app (${wt.branch_name})`
            : `worktree · ${wt.branch_name}`
        return { op: 'worktree_switched', worktree: { ...wt } }
      }

      case 'reclaim_managed_worktree': {
        const wt = this.worktrees.find((w) => w.worktree_id === req.worktree_id)
        if (!wt) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Worktree ${req.worktree_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (wt.kind === 'shared_checkout') {
          return {
            op: 'worktree_reclaimed',
            worktree_id: wt.worktree_id,
            outcome: { kind: 'rejected_shared_checkout' },
          }
        }
        if (wt.active_turn_count > 0 || wt.destructive_git_blocked) {
          return {
            op: 'worktree_reclaimed',
            worktree_id: wt.worktree_id,
            outcome: { kind: 'rejected_active_turns', active_turns: Math.max(1, wt.active_turn_count) },
          }
        }
        if (req.stage === 'begin_quiesce') {
          if (wt.lifecycle.kind !== 'active') {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: `Worktree ${wt.worktree_id} must be active before begin_quiesce (current: ${wt.lifecycle.kind})`,
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          wt.lifecycle = { kind: 'quiescing' }
        } else if (req.stage === 'abort_quiesce') {
          if (wt.lifecycle.kind !== 'quiescing') {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: `Worktree ${wt.worktree_id} must be quiescing before abort_quiesce (current: ${wt.lifecycle.kind})`,
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          wt.lifecycle = { kind: 'active' }
        } else if (req.stage === 'tombstone_to_trash') {
          if (wt.lifecycle.kind !== 'quiescing') {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: `Worktree ${wt.worktree_id} must be quiescing before tombstone_to_trash (current: ${wt.lifecycle.kind})`,
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          wt.lifecycle = { kind: 'tombstoned_in_trash', tombstoned_at_ms: ts }
        } else {
          if (wt.lifecycle.kind !== 'tombstoned_in_trash' && wt.lifecycle.kind !== 'reaped') {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: `Worktree ${wt.worktree_id} must be tombstoned_in_trash or reaped before complete_reap (current: ${wt.lifecycle.kind})`,
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          wt.lifecycle = { kind: 'reaped', reaped_at_ms: ts }
          this.worktrees = this.worktrees.filter((w) => w.worktree_id !== wt.worktree_id)
        }
        return {
          op: 'worktree_reclaimed',
          worktree_id: wt.worktree_id,
          outcome: { kind: 'transitioned', lifecycle: wt.lifecycle },
        }
      }

      case 'prepare_scm_hook_plan': {
        const wt = this.worktrees.find((w) => w.worktree_id === req.worktree_id)
        if (!wt) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Worktree ${req.worktree_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const planId = this.nextId('hookplan')
        const hookSha = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
        const combined = '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08'
        const isPush = req.action.kind === 'push'
        const plan: HookApprovalRequestSummary = {
          plan_id: planId,
          worktree_id: wt.worktree_id,
          action: req.action,
          combined_digest: combined,
          hooks: [
            {
              kind: isPush ? 'pre_push' : 'worktree_setup',
              relative_label: isPush ? '.git/hooks/pre-push' : '.hexagon/worktree-setup.sh',
              preview_summary: isPush
                ? 'Runs pre-push validation checks on the repository before pushing commits'
                : 'Installs workspace dependencies inside the isolated worktree',
              identity: {
                device_id: 16777220,
                inode: 9842103,
                sha256: hookSha,
              },
            },
          ],
          hooks_enabled_by_user: req.hooks_enabled_by_user,
          expires_at_ms: ts + 300_000,
        }
        this.hookPlans.set(planId, plan)
        return {
          op: 'scm_hook_plan_prepared',
          plan,
          requires_human_approval: req.hooks_enabled_by_user,
        }
      }

      case 'execute_approved_scm_hook': {
        const plan = this.hookPlans.get(req.plan_id)
        if (!plan || plan.worktree_id !== req.worktree_id) {
          return {
            op: 'scm_hook_executed',
            outcome: { kind: 'denied', reason: 'Hook plan expired or not found' },
          }
        }
        if (!req.hooks_enabled_by_user) {
          return {
            op: 'scm_hook_executed',
            outcome: { kind: 'executed_with_hooks_disabled' },
          }
        }
        if (plan.combined_digest !== req.expected_combined_digest) {
          return {
            op: 'scm_hook_executed',
            outcome: { kind: 'rejected_toctou_mismatch', detail: 'Hook file digest changed before execution' },
          }
        }
        this.hookPlans.delete(req.plan_id)
        return {
          op: 'scm_hook_executed',
          outcome: {
            kind: 'executed_approved',
            plan_id: req.plan_id,
            combined_digest: req.expected_combined_digest,
          },
        }
      }

      case 'control_mcp_server': {
        const srv = this.mcpServers.find((s) => s.server_id === req.server_id)
        if (!srv) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `MCP server ${req.server_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (req.action.kind === 'enable') {
          srv.enabled = true
          if (srv.state.kind === 'tripped') {
            srv.state = { kind: 'dormant' }
            srv.observed_rss_bytes = 0
          }
        } else if (req.action.kind === 'disable') {
          srv.enabled = false
          srv.state = { kind: 'dormant' }
          srv.observed_rss_bytes = 0
          srv.scale_to_zero_remaining_ms = null
        } else if (req.action.kind === 'wake') {
          srv.enabled = true
          const rss = 28 * 1024 * 1024
          srv.state = { kind: 'warm', last_active_at_ms: ts, active_calls: 0, observed_rss_bytes: rss }
          srv.observed_rss_bytes = rss
          srv.scale_to_zero_remaining_ms = srv.idle_timeout_ms
          srv.spawn_count += 1
        } else if (req.action.kind === 'reclaim') {
          srv.state = { kind: 'dormant' }
          srv.observed_rss_bytes = 0
          srv.scale_to_zero_remaining_ms = null
        }
        return { op: 'mcp_server_updated', server: { ...srv } }
      }

      case 'bind_bot_skill': {
        const existingIdx = this.skillBindings.findIndex(
          (b) => b.target.kind === 'bot' && b.target.bot_id === req.bot_id && b.skill_name === req.skill_name,
        )
        const binding: SkillBindingSummary = {
          target: { kind: 'bot', bot_id: req.bot_id },
          skill_name: req.skill_name,
          content_digest: req.content_digest,
          enabled: true,
          credential_ref: req.credential_ref ?? null,
        }
        if (existingIdx >= 0) this.skillBindings[existingIdx] = binding
        else this.skillBindings.push(binding)
        return { op: 'bot_skill_binding_updated', binding: { ...binding } }
      }

      case 'unbind_bot_skill': {
        const existingIdx = this.skillBindings.findIndex(
          (b) => b.target.kind === 'bot' && b.target.bot_id === req.bot_id && b.skill_name === req.skill_name,
        )
        const digest =
          (existingIdx >= 0 ? this.skillBindings[existingIdx].content_digest : null) ??
          this.skillManifests.find((m) => m.name === req.skill_name)?.content_digest ??
          '00'.repeat(32)
        const binding: SkillBindingSummary = {
          target: { kind: 'bot', bot_id: req.bot_id },
          skill_name: req.skill_name,
          content_digest: digest,
          enabled: false,
          credential_ref: null,
        }
        if (existingIdx >= 0) this.skillBindings[existingIdx] = binding
        else this.skillBindings.push(binding)
        return { op: 'bot_skill_binding_updated', binding: { ...binding } }
      }

      case 'start_pty_session': {
        const ptyId = this.nextId('pty')
        const summary: PtySessionSummary = {
          pty_session_id: ptyId,
          session_id: req.session_id ?? null,
          workspace_scope_id: req.workspace_scope_id ?? null,
          dimensions: { ...req.dimensions },
          state: 'running',
          started_at_ms: ts,
        }
        this.ptySessions.set(ptyId, summary)
        return { op: 'pty_session_started', pty: { ...summary } }
      }

      case 'write_pty_input': {
        const pty = this.ptySessions.get(req.pty_session_id)
        if (!pty || pty.state !== 'running') {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `PTY session ${req.pty_session_id} is not running`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const trimmed = req.data.replace(/[\r\n]+$/, '')
        const isFail = /\b(fail|false|exit\s+1)\b/i.test(trimmed)
        const isFlood = /\b(flood|backpressure)\b/i.test(trimmed)
        this.schedule(() => {
          const outSeq = this.streamSeq + 1
          this.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
            channel: 'pty_output',
            event: {
              kind: 'output_chunk',
              pty_session_id: req.pty_session_id,
              seq: outSeq,
              data: `$ ${trimmed}\n${isFail ? 'command failed (exit 1)' : `ok: ${trimmed}`}\n`,
              backpressure: isFlood
                ? { dropped_bytes: 16_384, truncated: true, coalesced_chunks: 12 }
                : null,
              timestamp_ms: nowMs(),
            },
          })
          const oscSeq = this.streamSeq + 1
          this.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
            channel: 'pty_output',
            event: {
              kind: 'osc7501',
              seq: oscSeq,
              event: {
                pty_session_id: req.pty_session_id,
                phase: 'command_completed',
                status_text: isFail ? 'Failed' : 'Completed',
                truncated: isFlood,
                exit_code: isFail ? 1 : 0,
                command_label: trimmed || 'shell',
                duration_ms: 42,
                observed_at_ms: nowMs(),
              },
            },
          })
        }, this.streamDelayMs)
        return {
          op: 'pty_input_accepted',
          pty_session_id: req.pty_session_id,
          accepted_bytes: req.data.length,
          lane: req.lane,
        }
      }

      case 'resize_pty_session': {
        const pty = this.ptySessions.get(req.pty_session_id)
        if (!pty) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `PTY session ${req.pty_session_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        pty.dimensions = { ...req.dimensions }
        return {
          op: 'pty_session_resized',
          pty_session_id: req.pty_session_id,
          dimensions: { ...req.dimensions },
        }
      }

      case 'terminate_pty_session': {
        const pty = this.ptySessions.get(req.pty_session_id)
        if (pty) {
          pty.state = 'terminated'
        }
        this.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
          channel: 'pty_output',
          event: {
            kind: 'exited',
            pty_session_id: req.pty_session_id,
            seq: this.streamSeq + 1,
            exit_code: 0,
            cleanup: 'confirmed',
            timestamp_ms: ts,
          },
        })
        return {
          op: 'pty_session_terminated',
          pty_session_id: req.pty_session_id,
          cleanup: 'confirmed',
        }
      }

      case 'resolve_recovery_checkpoint': {
        const entry = this.recoveryCheckpoints.find(
          (e) => e.command_id === req.command_id && e.action_id === req.action_id,
        )
        if (!entry) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Recovery checkpoint ${req.command_id}/${req.action_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        entry.status = req.decision === 'confirm_resume' ? 'completed' : 'cancelled'
        entry.disposition = { kind: 'terminal' }
        entry.has_unknown_external_write = false
        entry.has_pending_human_approval = false
        return {
          op: 'recovery_checkpoint_resolved',
          entry: { ...entry },
          applied_decision: req.decision,
        }
      }

      case 'prepare_service': {
        const draftId = this.nextId('svc-draft')
        const prepared: PreparedServiceDraft = {
          draft_id: draftId,
          endpoint_preview: req.draft.base_url.trim(),
          protocol: req.draft.protocol,
          requires_credential_enrollment: !req.draft.local_no_key,
          expires_at_ms: ts + 300_000,
        }
        this.preparedServiceDrafts.set(draftId, { draft: req.draft, prepared })
        return { op: 'service_prepared', prepared }
      }

      case 'begin_credential_enrollment': {
        const entry = this.preparedServiceDrafts.get(req.draft_id)
        if (!entry) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Prepared service draft ${req.draft_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return {
          op: 'credential_enrollment_started',
          challenge: {
            credential_receipt_id: this.nextId('cred-receipt'),
            draft_id: req.draft_id,
            keychain_service: 'com.hexagon.v2.service',
            endpoint_preview: entry.prepared.endpoint_preview,
            protocol: entry.prepared.protocol,
            rev_binding: 1,
            expires_at_ms: ts + 300_000,
          },
        }
      }

      case 'create_service': {
        const entry = this.preparedServiceDrafts.get(req.draft_id)
        if (!entry) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Prepared service draft ${req.draft_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const preset = this.providerPresets.find((p) => p.id === entry.draft.preset_id)
        const svc: ServiceView = {
          id: this.nextId('svc'),
          rev: 1,
          preset_id: entry.draft.preset_id ?? null,
          brand_key: entry.draft.brand_key ?? preset?.brand_key ?? null,
          name: entry.draft.name,
          protocol: entry.draft.protocol,
          endpoint_display: entry.prepared.endpoint_preview,
          enabled: req.enabled,
          key_state: entry.draft.local_no_key
            ? { kind: 'local_no_key' }
            : req.credential_receipt_id
              ? { kind: 'stored', fingerprint_redacted: 'keychain-...demo' }
              : { kind: 'missing' },
          test_state: { kind: 'untested' },
          model_count: preset?.example_models.length ?? 2,
          is_background_utility: false,
        }
        this.services.push(svc)
        this.preparedServiceDrafts.delete(req.draft_id)
        this.emit((t) => t.kind === 'service_events', {
          channel: 'service_changed',
          event: { kind: 'created', service_id: svc.id, rev: svc.rev, service: svc, timestamp_ms: ts },
        })
        return { op: 'service_saved', service: { ...svc } }
      }

      case 'update_service': {
        const idx = this.services.findIndex((s) => s.id === req.service_id)
        const entry = this.preparedServiceDrafts.get(req.draft_id)
        if (idx < 0 || !entry) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Service ${req.service_id} or draft ${req.draft_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const prev = this.services[idx]
        const next: ServiceView = {
          ...prev,
          rev: prev.rev + 1,
          name: entry.draft.name,
          protocol: entry.draft.protocol,
          endpoint_display: entry.prepared.endpoint_preview,
          key_state: entry.draft.local_no_key
            ? { kind: 'local_no_key' }
            : req.credential_receipt_id
              ? { kind: 'stored', fingerprint_redacted: 'keychain-...rot' }
              : prev.key_state,
        }
        this.services[idx] = next
        this.preparedServiceDrafts.delete(req.draft_id)
        return { op: 'service_saved', service: { ...next } }
      }

      case 'set_service_enabled': {
        const idx = this.services.findIndex((s) => s.id === req.service_id)
        if (idx < 0) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Service ${req.service_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const next = { ...this.services[idx], rev: this.services[idx].rev + 1, enabled: req.enabled }
        this.services[idx] = next
        return { op: 'service_saved', service: { ...next } }
      }

      case 'delete_service': {
        this.services = this.services.filter((s) => s.id !== req.service_id)
        return { op: 'service_deleted', service_id: req.service_id }
      }

      case 'test_service': {
        const svc = this.services.find((s) => s.id === req.service_or_draft_id)
        const isMinimal = req.mode === 'minimal_generation'
        if (isMinimal && !req.model_id?.trim()) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'MinimalGeneration test requires a non-empty model_id',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const verifiedUntil = isMinimal ? ts + 3_600_000 : null
        if (svc) {
          svc.test_state = isMinimal
            ? {
                kind: 'verified',
                checked_at_ms: ts,
                latency_ms: 142,
                model_id: req.model_id!.trim(),
                verified_until_ms: verifiedUntil!,
              }
            : { kind: 'reachable', checked_at_ms: ts, latency_ms: 118, model_count: svc.model_count }
        }
        return {
          op: 'service_tested',
          result: {
            service_or_draft_id: req.service_or_draft_id,
            reachable: true,
            auth_ok: true,
            model_listed: true,
            http_status: 200,
            elapsed_ms: isMinimal ? 142 : 118,
            reason: null,
            verified_until_ms: verifiedUntil,
          },
        }
      }

      case 'set_background_utility_route': {
        for (const s of this.services) {
          s.is_background_utility = Boolean(req.service_id && s.id === req.service_id)
        }
        return {
          op: 'background_utility_route_updated',
          service_id: req.service_id ?? null,
          model_id: req.model_id ?? null,
        }
      }

      case 'select_turn_model': {
        const key = `${req.session_id}:${req.bot_id}`
        const prev = this.modelSelections.get(key)
        const nextRev = (prev?.rev ?? req.expected_rev) + 1
        const resolution: ResolvedModelSelection = {
          session_id: req.session_id,
          bot_id: req.bot_id,
          rev: nextRev,
          saved_backend_id: req.backend_id,
          saved_model_id: req.model_id,
          saved_effort: req.effort ?? null,
          next_turn_backend_id: req.backend_id,
          next_turn_model_id: req.model_id,
          next_turn_effort: req.effort ?? null,
          active_backend_id: null,
          active_model_id: null,
          active_effort: null,
          applied_policy: req.policy,
          resolved_at_ms: ts,
        }
        this.modelSelections.set(key, resolution)
        return { op: 'turn_model_selected', resolution, handoff: null }
      }

      case 'set_keep_awake_mode': {
        this.keepAwakeState = {
          ...this.keepAwakeState,
          mode: req.mode,
          active_assertion: req.mode === 'always_on',
          expires_at_ms: req.ttl_ms ? ts + req.ttl_ms : null,
        }
        this.emit((t) => t.kind === 'keep_awake', {
          channel: 'keep_awake_changed',
          state: { ...this.keepAwakeState },
        })
        return { op: 'keep_awake_updated', state: { ...this.keepAwakeState } }
      }

      case 'prepare_backend_update': {
        const info = this.backendUpdates.find((u) => u.backend_id === req.backend_id)
        const planId = this.nextId('upd-plan')
        const plan: BackendUpdatePlan = {
          plan_id: planId,
          backend_id: req.backend_id,
          from_version: info?.installed_version ?? '0.18.2',
          target_version: info?.latest_version ?? '0.19.0',
          channel: info?.channel ?? 'stable',
          install_path_kind: info?.install_path_kind ?? 'homebrew',
          expected_pin: 'c3'.repeat(32),
          display_command: `brew upgrade ${req.backend_id}`,
          rollback_hint: `brew switch ${req.backend_id}`,
          runnable: info?.status === 'update_available',
          expires_at_ms: ts + 600_000,
        }
        this.backendUpdatePlans.set(planId, plan)
        return { op: 'backend_update_prepared', plan }
      }

      case 'confirm_backend_update': {
        return this.executeConfirmBackendUpdate(req.plan_id, req.expected_pin)
      }

      case 'add_project': {
        if (req.workspace.kind === 'unbound') {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Project workspace must be bound',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const proj: ProjectEntry = {
          project_id: this.nextId('proj'),
          workspace: req.workspace,
          kind: req.workspace.kind === 'git_repo' ? 'git_repo' : 'plain_folder',
          display_name: req.display_name?.trim() || req.workspace.display_name,
          default_bot_id: req.default_bot_id ?? null,
          rules_markdown: req.rules_markdown ?? '',
          pinned: req.pinned,
          archived: false,
          rev: 1,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        this.projects.unshift(proj)
        return { op: 'project_added', project: { ...proj } }
      }

      case 'update_project': {
        const idx = this.projects.findIndex((p) => p.project_id === req.project_id)
        if (idx < 0) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Project ${req.project_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const prev = this.projects[idx]
        const next: ProjectEntry = {
          ...prev,
          display_name: req.display_name !== undefined && req.display_name !== null ? req.display_name : prev.display_name,
          default_bot_id: req.default_bot_id !== undefined ? req.default_bot_id : prev.default_bot_id,
          rules_markdown: req.rules_markdown !== undefined && req.rules_markdown !== null ? req.rules_markdown : prev.rules_markdown,
          pinned: req.pinned !== undefined && req.pinned !== null ? req.pinned : prev.pinned,
          archived: req.archived !== undefined && req.archived !== null ? req.archived : prev.archived,
          rev: prev.rev + 1,
          updated_at_ms: ts,
        }
        this.projects[idx] = next
        return { op: 'project_updated', project: { ...next } }
      }

      case 'remove_project': {
        this.projects = this.projects.filter((p) => p.project_id !== req.project_id)
        return { op: 'project_removed', project_id: req.project_id }
      }

      case 'prepare_connector_auth': {
        const existing = req.connector_id
          ? this.connectors.find((c) => c.id === req.connector_id)
          : this.connectors.find((c) => c.kind === req.kind)
        const connectorId = existing?.id ?? this.nextId('conn')
        const challengeId = this.nextId('chal')
        const plan: ConnectorAuthPlan = {
          connector_id: connectorId,
          kind: req.kind,
          challenge_id: challengeId,
          requested_scopes: req.requested_scopes,
          auth_url_hint: `https://oauth.hexagon.local/${req.kind}`,
          uses_local_delegate: req.kind === 'github',
          expires_at_ms: ts + 300_000,
        }
        this.connectorPlans.set(challengeId, plan)
        return { op: 'connector_auth_prepared', plan }
      }

      case 'complete_connector_auth': {
        const plan = this.connectorPlans.get(req.challenge_id)
        let conn = this.connectors.find((c) => c.id === req.connector_id)
        if (!conn) {
          conn = {
            id: req.connector_id,
            kind: plan?.kind ?? 'custom_mcp',
            display_name: plan?.kind ?? 'Connector',
            status: 'connected',
            account_display: '@demo-user',
            scopes: plan?.requested_scopes ?? [],
            brand_key: plan?.kind ?? 'mcp',
            rev: 1,
          }
          this.connectors.push(conn)
        } else {
          conn.status = 'connected'
          conn.account_display = conn.account_display ?? '@demo-user'
          conn.rev += 1
        }
        this.connectorPlans.delete(req.challenge_id)
        return { op: 'connector_auth_completed', connector: { ...conn } }
      }

      case 'disconnect_connector': {
        const conn = this.connectors.find((c) => c.id === req.connector_id)
        if (conn) {
          conn.status = 'disconnected'
          conn.account_display = null
          conn.rev += 1
        }
        return { op: 'connector_disconnected', connector_id: req.connector_id }
      }

      case 'update_look_around_config': {
        const bot = this.bots.find((b) => b.bot_id === req.bot_id)
        if (bot) {
          bot.look_around = { ...req.config }
        }
        return { op: 'look_around_config_updated', bot_id: req.bot_id, config: { ...req.config } }
      }

      case 'trigger_look_around': {
        const runRefId = this.nextId('patrol')
        const bot = this.bots.find((b) => b.bot_id === req.bot_id)
        if (bot?.look_around) {
          bot.look_around = { ...bot.look_around, last_run_at_ms: ts }
        }
        return { op: 'look_around_triggered', bot_id: req.bot_id, run_ref_id: runRefId, started_at_ms: ts }
      }

      case 'dispatch_look_around_suggestion': {
        const sugg = this.lookAroundSuggestions.find((s) => s.suggestion_id === req.suggestion_id)
        if (sugg) sugg.status = 'dispatched'
        const targetSessionId = req.target_session_id ?? this.sessions.keys().next().value ?? this.nextId('sess')
        return {
          op: 'look_around_suggestion_dispatched',
          suggestion_id: req.suggestion_id,
          session_id: targetSessionId,
          turn_id: null,
        }
      }

      case 'resolve_needs_you': {
        const idx = this.needsYouEntries.findIndex((e) => e.item_id === req.item_id)
        if (idx < 0) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `NeedsYou entry ${req.item_id} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (this.needsYouEntries[idx].detail.kind === 'tool_approval') {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'ToolApproval entries must be resolved via ResolveToolApproval, not ResolveNeedsYou',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const [removed] = this.needsYouEntries.splice(idx, 1)
        if (removed.detail.kind === 'look_around_suggestion') {
          const targetSuggId = removed.detail.suggestion.suggestion_id
          const sugg = this.lookAroundSuggestions.find((s) => s.suggestion_id === targetSuggId)
          if (sugg) {
            sugg.status = req.decision.kind === 'dismiss' || req.decision.kind === 'deny' ? 'dismissed' : 'dispatched'
          }
        }
        return {
          op: 'needs_you_resolved',
          receipt: {
            item_id: req.item_id,
            host_approval_receipt_id: req.host_approval_receipt_id ?? null,
            resolved_at_ms: ts,
          },
        }
      }

      case 'review_proposed_plan': {
        const snap = this.requireSession(req.session_id)
        const card = (snap.proposed_plans ?? []).find((p) => p.plan_id === req.plan_id) ?? {
          plan_id: req.plan_id,
          session_id: req.session_id,
          turn_id: null,
          title: 'Implementation Plan',
          steps: [],
          status: 'pending' as const,
          revision_note: null,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        card.status = req.approved ? 'approved' : 'revision_requested'
        card.revision_note = req.revision_note ?? null
        card.updated_at_ms = ts
        return { op: 'proposed_plan_reviewed', plan: { ...card } }
      }

      case 'revert_turn_checkpoint': {
        this.turnDiffs.delete(req.session_id)
        return {
          op: 'turn_checkpoint_reverted',
          session_id: req.session_id,
          turn_id: req.turn_id,
          reverted_files: ['src/transport/client.ts'],
          reverted_at_ms: ts,
        }
      }

      case 'compact_session_context': {
        const snap = this.requireSession(req.session_id)
        const before = snap.context_usage ?? {
          used_tokens: 92_000,
          window_tokens: 200_000,
          auto_compact_threshold_pct: 80,
          breakdown: {
            system_rules: 8_000,
            mcp_schemas: 12_000,
            memory: 6_000,
            conversation: 58_000,
            output_reserve: 8_000,
          },
        }
        const nextUsed = Math.max(8_000, Math.round(before.used_tokens * 0.35))
        const after = {
          ...before,
          used_tokens: nextUsed,
          breakdown: before.breakdown
            ? {
                ...before.breakdown,
                conversation: Math.max(2_000, Math.round(before.breakdown.conversation * 0.25)),
              }
            : null,
        }
        snap.context_usage = after
        return {
          op: 'session_context_compacted',
          session_id: req.session_id,
          before,
          after,
          compacted_at_ms: ts,
        }
      }

      case 'write_workspace_file': {
        const existing = this.workspaceFiles.find((f) => f.rel_path === req.rel_path)
        if (existing && req.expected_sha256 && existing.sha256 !== req.expected_sha256) {
          throw new ProtocolErrorException({
            code: 'conflict',
            message: 'File was modified externally on disk (SHA-256 mismatch)',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const nextSha = demoSha256Hex(req.content_utf8)
        if (existing) {
          existing.content_utf8 = req.content_utf8
          existing.sha256 = nextSha
          existing.git_status = 'M'
        } else {
          this.workspaceFiles.push({
            rel_path: req.rel_path,
            content_utf8: req.content_utf8,
            sha256: nextSha,
            git_status: 'A',
          })
        }
        return {
          op: 'workspace_file_written',
          result: {
            rel_path: req.rel_path,
            sha256: nextSha,
            bytes_written: req.content_utf8.length,
          },
        }
      }

      default: {
        const w3Res = this.w3.handleCommand(req)
        if (w3Res) return w3Res
        // Fail-closed: host-only commands (e.g. raw path binding) cannot be dispatched from renderer.
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Host-only command cannot be dispatched from renderer',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
    }
  }

  async subscribe(
    topic: StreamTopic,
    handlers: StreamHandlers,
    options?: SubscribeOptions,
  ): Promise<StreamSubscriptionHandle> {
    const requestedId = options?.subscriptionId
    if (requestedId !== undefined && this.subs.has(requestedId)) {
      throw new ProtocolErrorException({
        code: 'conflict',
        message: `Duplicate active subscription_id: ${requestedId}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    const id = requestedId ?? this.nextUniqueSubId(topic)
    const since =
      options?.sinceSeq !== undefined && options?.sinceSeq !== null
        ? assertSafeU64(options.sinceSeq, 'since_seq')
        : null
    const handleState: DemoSubHandleState = {
      currentId: id,
      disposed: false,
      sub: null,
    }
    const sub: DemoSub = { id, topic, handlers, lastSeq: since, handleState }
    handleState.sub = sub
    this.subs.set(id, sub)

    if (topic.kind === 'usage_micro_card') {
      this.schedule(() => {
        if (!this.subs.has(id)) return
        const seq = this.streamSeq + 1
        this.streamSeq = seq
        sub.lastSeq = seq
        handlers.onEvent({ channel: 'usage_micro_card', tick: { ...this.microCardTick, timestamp_ms: nowMs() } }, seq)
      }, 0)
    }

    if (topic.kind === 'cua_status' && this.cuaRun) {
      const snap = this.cuaRun
      this.schedule(() => {
        if (!this.subs.has(id)) return
        const seq = this.streamSeq + 1
        this.streamSeq = seq
        sub.lastSeq = seq
        handlers.onEvent({ channel: 'cua_updated', snapshot: snap }, seq)
      }, 0)
    }

    if (topic.kind === 'cua_global_status') {
      const globalSnap = this.buildCuaGlobalSnapshot()
      this.schedule(() => {
        if (!this.subs.has(id)) return
        const seq = this.streamSeq + 1
        this.streamSeq = seq
        sub.lastSeq = seq
        handlers.onEvent({ channel: 'cua_global_status', snapshot: globalSnap }, seq)
      }, 0)
    }

    if (topic.kind === 'browser_status') {
      const bs = this.browserSessions.get(topic.session_id)
      if (bs) {
        this.schedule(() => {
          if (!this.subs.has(id)) return
          const seq = this.streamSeq + 1
          this.streamSeq = seq
          sub.lastSeq = seq
          handlers.onEvent(
            {
              channel: 'browser_status',
              event: {
                session_id: bs.session_id,
                state: bs.state,
                latest_frame: bs.latestFrame ? { ...bs.latestFrame } : null,
                cleanup: null,
                reason: null,
                updated_at_ms: nowMs(),
              },
            },
            seq,
          )
        }, 0)
      }
    }

    if (topic.kind === 'pty_output') {
      const pty = this.ptySessions.get(topic.pty_session_id)
      if (pty && pty.state === 'running') {
        this.schedule(() => {
          if (!this.subs.has(id)) return
          const seq = this.streamSeq + 1
          this.streamSeq = seq
          sub.lastSeq = seq
          handlers.onEvent(
            {
              channel: 'pty_output',
              event: {
                kind: 'output_chunk',
                pty_session_id: pty.pty_session_id,
                seq,
                data: `Hexagon managed terminal ready (${pty.dimensions.cols}x${pty.dimensions.rows})\n`,
                backpressure: null,
                timestamp_ms: nowMs(),
              },
            },
            seq,
          )
        }, 0)
      }
    }

    return {
      subscriptionId: id,
      topic,
      getCurrentSubscriptionId: () => handleState.currentId,
      getLastSeq: () => handleState.sub?.lastSeq ?? null,
      unsubscribe: () => {
        handleState.disposed = true
        return this.unsubscribe(handleState.currentId)
      },
    }
  }

  async unsubscribe(subscriptionId: SubscriptionId): Promise<void> {
    const existing = this.subs.get(subscriptionId)
    if (existing) {
      existing.handleState.disposed = true
      this.subs.delete(subscriptionId)
    }
    this.retiredSubIds.add(subscriptionId)
  }

  async dispose(): Promise<void> {
    for (const t of this.timers) clearTimeout(t)
    this.timers.clear()
    for (const [id, sub] of this.subs.entries()) {
      sub.handleState.disposed = true
      this.retiredSubIds.add(id)
    }
    this.subs.clear()
  }

  private streamDemoReply(
    snap: CanonicalSessionSnapshot,
    botId: BotId,
    turnId: string,
    backendId: BackendId,
    modelId: string,
    userText: string,
    routingRationale: string | null = null,
  ): void {
    const sessionId = snap.summary.session_id
    const emitDelta = (delta: Extract<StreamPayload, { channel: 'session_delta' }>['delta']) => {
      this.emit((t) => t.kind === 'session_timeline' && t.session_id === sessionId, {
        channel: 'session_delta',
        delta,
      })
    }

    const triggerError = /trigger_error/i.test(userText)
    const triggerFallback = /\/demo\s+429|fallback|429/i.test(userText)
    const triggerUnknown = /unknown_side_effect/i.test(userText)

    this.schedule(() => {
      emitDelta({
        kind: 'turn_started',
        session_id: sessionId,
        turn_id: turnId,
        bot_id: botId,
        attempt_epoch: 1,
        backend_id: backendId,
        model_id: modelId,
        seq: this.streamSeq + 1,
        timestamp_ms: nowMs(),
        routing_rationale: routingRationale,
      })

      this.schedule(() => {
        emitDelta({
          kind: 'reasoning_delta',
          session_id: sessionId,
          turn_id: turnId,
          bot_id: botId,
          attempt_epoch: 1,
          seq: this.streamSeq + 1,
          delta: 'Analyzing request scope, workspace state, and safe verification steps…',
          elapsed_ms: 820,
          live_tok_per_sec: 71.5,
        })

        this.schedule(() => {
          const readReceipt = {
            call_id: this.nextId('call'),
            tool_name: 'fs_read',
            tier: 'read_chip' as const,
            status: 'committed' as const,
            summary: 'packages/protocol-ts/src/bindings.ts',
            affected_target: 'packages/protocol-ts/src/bindings.ts',
          }
          emitDelta({
            kind: 'tool_event',
            session_id: sessionId,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: 1,
            seq: this.streamSeq + 1,
            receipt: readReceipt,
          })

          if (triggerError) {
            snap.summary.is_running = false
            emitDelta({
              kind: 'turn_failed',
              session_id: sessionId,
              turn_id: turnId,
              bot_id: botId,
              attempt_epoch: 1,
              seq: this.streamSeq + 1,
              failure: 'chain_exhausted',
              error: {
                code: 'quota_exhausted',
                message: 'All configured engines in the fallback chain are currently exhausted.',
                retryable: true,
                recovery_action: { kind: 'open_engine_center', backend_id: backendId },
              },
              per_slot_reasons: [
                { backend_id: backendId, model_id: modelId, code: 'quota_exhausted', detail: 'Quota 0% remaining' },
              ],
            })
            return
          }

          let activeEpoch = 1
          let activeBackend = backendId
          let activeModel = modelId
          if (triggerFallback) {
            const bot = this.bots.find((b) => b.bot_id === botId) ?? this.bots[0]
            const chain = bot ? this.fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id) : undefined
            const nextSlot =
              chain?.slots.find((s) => s.backend_id !== backendId && s.health.kind !== 'disabled') ??
              chain?.slots[1]
            activeEpoch = 2
            activeBackend = nextSlot?.backend_id ?? 'codex-acp'
            activeModel = nextSlot?.model_id ?? 'gpt-5-codex'
            const targetDisplayName =
              this.backends.find((b) => b.backend_id === activeBackend)?.display_name ?? activeBackend
            const trace = {
              session_id: sessionId,
              turn_id: turnId,
              bot_id: botId,
              from_attempt_epoch: 1,
              to_attempt_epoch: 2,
              from_backend_id: backendId,
              from_model_id: modelId,
              to_backend_id: activeBackend,
              to_model_id: activeModel,
              reason: 'rate_limited' as const,
              handoff_used: true,
              synced_through_seq: snap.head_seq,
              timestamp_ms: nowMs(),
              summary: `Rate limit reached — switched to ${targetDisplayName} with context preserved`,
            }
            const swSeq = snap.head_seq + 1
            snap.head_seq = swSeq
            snap.summary.last_seq = swSeq
            snap.entries.push({
              seq: swSeq,
              session_id: sessionId,
              timestamp_ms: nowMs(),
              kind: { kind: 'switchover_notice', trace },
            })
            emitDelta({ kind: 'switchover', seq: swSeq, trace })
          }

          const writeReceipt = {
            call_id: this.nextId('call'),
            tool_name: 'apply_patch',
            tier: 'write_or_command_card' as const,
            status: triggerUnknown ? ('outcome_unknown' as const) : ('committed' as const),
            summary: triggerUnknown
              ? 'Patch write interrupted before commit confirmation'
              : 'Validated changes and ran targeted checks (pass)',
            affected_target: 'ui/src/App.tsx',
          }
          emitDelta({
            kind: 'tool_event',
            session_id: sessionId,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: activeEpoch,
            seq: this.streamSeq + 1,
            receipt: writeReceipt,
          })

          const replyText = `Done. Processed your request: "${userText.slice(0, 80)}".\n\n- Active engine: \`${activeBackend}\` (\`${activeModel}\`)\n- Workspace: \`${snap.summary.workspace.kind === 'unbound' ? 'unbound' : snap.summary.workspace.display_name}\``
          emitDelta({
            kind: 'text_delta',
            session_id: sessionId,
            turn_id: turnId,
            bot_id: botId,
            attempt_epoch: activeEpoch,
            seq: this.streamSeq + 1,
            delta: replyText,
          })

          this.schedule(() => {
            const committedSeq = snap.head_seq + 1
            snap.head_seq = committedSeq
            snap.summary.last_seq = committedSeq
            snap.summary.is_running = false
            snap.summary.updated_at_ms = nowMs()
            snap.entries.push({
              seq: committedSeq,
              session_id: sessionId,
              timestamp_ms: nowMs(),
              kind: {
                kind: 'assistant_message',
                bot_id: botId,
                turn_id: turnId,
                attempt_epoch: activeEpoch,
                backend_id: activeBackend,
                model_id: activeModel,
                text: replyText,
                reasoning_summary: {
                  summary_text: 'Analyzed request scope, workspace state, and verification plan.',
                  duration_ms: 1120,
                  tok_per_sec: 74.8,
                },
                tool_receipts: [readReceipt, writeReceipt],
                routing_rationale: routingRationale,
              },
            })
            emitDelta({
              kind: 'turn_completed',
              session_id: sessionId,
              turn_id: turnId,
              bot_id: botId,
              attempt_epoch: activeEpoch,
              seq: this.streamSeq + 1,
              committed_seq: committedSeq,
              active_generation_ms: 1480,
              output_tokens: 112,
              live_tok_per_sec: 75.6,
            })
          }, this.streamDelayMs)
        }, this.streamDelayMs)
      }, this.streamDelayMs)
    }, this.streamDelayMs)
  }

  private buildUsageReport(window: UsageWindow, dimension: UsageAttributionDimension): UsageReport {
    const mult = window === 'one_hour' ? 1 : window === 'twenty_four_hours' ? 6 : window === 'seven_days' ? 28 : 95
    const now = nowMs()
    const stepMs = window === 'one_hour' ? 300_000 : window === 'twenty_four_hours' ? 3_600_000 : 86_400_000
    const pointsCount = 8
    const series: UsageSeriesPoint[] = Array.from({ length: pointsCount }, (_, i) => ({
      bucket_start_ms: now - (pointsCount - 1 - i) * stepMs,
      input_tokens: Math.round((4200 + i * 780) * mult),
      output_tokens: Math.round((1650 + i * 320) * mult),
      cache_read_tokens: Math.round((2900 + i * 510) * mult),
      estimated_cost_usd: Number(((0.18 + i * 0.04) * mult).toFixed(2)),
    }))

    const attribution: UsageAttributionRow[] =
      dimension === 'backend_model'
        ? [
            {
              dimension,
              row_key: 'claude-code:claude-sonnet-4-5',
              label: 'Claude Code CLI · claude-sonnet-4-5',
              backend_id: 'claude-code',
              model_id: 'claude-sonnet-4-5',
              input_tokens: 48200 * mult,
              output_tokens: 16400 * mult,
              cache_read_tokens: 34100 * mult,
              cache_hit_ratio: 0.71,
              avg_tok_per_sec: 72.4,
              active_generation_ms: 226_000 * mult,
              billing: { kind: 'subscription_included', estimated_usd: Number((1.42 * mult).toFixed(2)) },
              source: 'observed_local',
            },
            {
              dimension,
              row_key: 'codex-acp:gpt-5-codex',
              label: 'Codex ACP · gpt-5-codex',
              backend_id: 'codex-acp',
              model_id: 'gpt-5-codex',
              input_tokens: 21500 * mult,
              output_tokens: 8900 * mult,
              cache_read_tokens: 11200 * mult,
              cache_hit_ratio: 0.52,
              avg_tok_per_sec: 61.8,
              active_generation_ms: 144_000 * mult,
              billing: { kind: 'api_metered_usd', usd: Number((0.96 * mult).toFixed(2)) },
              source: 'estimated',
            },
          ]
        : dimension === 'bot_or_group'
          ? [
              {
                dimension,
                row_key: 'bot-architect',
                label: 'Architect',
                input_tokens: 41000 * mult,
                output_tokens: 14200 * mult,
                cache_read_tokens: 29400 * mult,
                cache_hit_ratio: 0.72,
                avg_tok_per_sec: 70.1,
                active_generation_ms: 202_000 * mult,
                billing: { kind: 'subscription_included', estimated_usd: Number((1.21 * mult).toFixed(2)) },
                source: 'observed_local',
              },
              {
                dimension,
                row_key: 'group-core',
                label: 'Core Engineering Squad',
                input_tokens: 28700 * mult,
                output_tokens: 11100 * mult,
                cache_read_tokens: 15900 * mult,
                cache_hit_ratio: 0.55,
                avg_tok_per_sec: 64.5,
                active_generation_ms: 168_000 * mult,
                billing: { kind: 'api_metered_usd', usd: Number((1.17 * mult).toFixed(2)) },
                source: 'estimated',
              },
            ]
          : [
              {
                dimension,
                row_key: 'sess-demo-repo',
                label: 'Transport & Fallback Audit',
                session_id: 'sess-demo-repo',
                workspace_display_name: 'hexagon-app',
                input_tokens: 52300 * mult,
                output_tokens: 18400 * mult,
                cache_read_tokens: 38200 * mult,
                cache_hit_ratio: 0.73,
                avg_tok_per_sec: 71.2,
                active_generation_ms: 258_000 * mult,
                billing: { kind: 'subscription_included', estimated_usd: Number((1.68 * mult).toFixed(2)) },
                source: 'observed_local',
              },
              {
                dimension,
                row_key: 'sess-welcome',
                label: 'Quick Start',
                session_id: 'sess-welcome',
                workspace_display_name: null,
                input_tokens: 17400 * mult,
                output_tokens: 6900 * mult,
                cache_read_tokens: 7100 * mult,
                cache_hit_ratio: 0.41,
                avg_tok_per_sec: 59.3,
                active_generation_ms: 112_000 * mult,
                billing: { kind: 'api_metered_usd', usd: Number((0.7 * mult).toFixed(2)) },
                source: 'estimated',
              },
            ]

    return {
      window,
      generated_at_ms: now,
      kpi: {
        live_tok_per_sec: this.microCardTick.live_tok_per_sec,
        live_tok_per_sec_sparkline: [
          48, 52, 55, 61, 58, 63, 66, 62, 69, 71, 68, 64, 60, 65, 67, 72, 74, 70, 66, 68, 63, 65, 66, 64,
        ],
        total_input_tokens: 69700 * mult,
        total_output_tokens: 25300 * mult,
        total_cache_read_tokens: 45300 * mult,
        total_cache_write_tokens: 6400 * mult,
        estimated_cost_usd: Number((2.38 * mult).toFixed(2)),
        cost_source: 'estimated',
        primary_quota: this.backends[0]?.quota ?? null,
        cache_hit_ratio: 0.65,
        avg_ttft_ms: 420,
        total_active_generation_ms: 370_000 * mult,
      },
      series,
      attribution,
    }
  }

  private buildUsageExport(window: UsageWindow, format: UsageExportFormat) {
    const report = this.buildUsageReport(window, 'session_workspace')
    if (format === 'json') {
      return {
        window,
        format,
        filename: `hexagon-usage-${window}.json`,
        mime_type: 'application/json',
        content: JSON.stringify(report, null, 2),
        row_count: report.attribution.length,
      }
    }
    const header = 'label,session_id,input_tokens,output_tokens,cache_read_tokens,avg_tok_per_sec,source'
    const lines = report.attribution.map(
      (r) =>
        `"${r.label.replace(/"/g, '""')}",${r.session_id ?? ''},${r.input_tokens},${r.output_tokens},${r.cache_read_tokens},${r.avg_tok_per_sec ?? ''},${r.source}`,
    )
    return {
      window,
      format,
      filename: `hexagon-usage-${window}.csv`,
      mime_type: 'text/csv',
      content: [header, ...lines].join('\n'),
      row_count: report.attribution.length,
    }
  }

  private requireSession(id: SessionId): CanonicalSessionSnapshot {
    const s = this.sessions.get(id)
    if (!s) {
      throw new ProtocolErrorException({
        code: 'not_found',
        message: `Session ${id} not found`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    return s
  }

  private requireMemory(id: MemoryId): MemoryEntry {
    const m = this.memories.find((x) => x.memory_id === id)
    if (!m) {
      throw new ProtocolErrorException({
        code: 'not_found',
        message: `Memory ${id} not found`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    return m
  }

  private requireBackend(id: BackendId): AgentBackendStatus {
    const b = this.backends.find((x) => x.backend_id === id)
    if (!b) {
      throw new ProtocolErrorException({
        code: 'not_found',
        message: `Backend ${id} not found`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    return b
  }
}
