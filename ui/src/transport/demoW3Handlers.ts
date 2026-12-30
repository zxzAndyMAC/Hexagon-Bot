// Cohesive Wave 3.2A / D41 DemoTransport state & handlers (<= 480 lines, D40 anti-bloat).
// Implements exact @hexagon/protocol-ts queries/commands and frozen R5 desktop shell invokes.
import {
  MAX_MEDIA_CHUNK_BYTES,
  MAX_TOOL_STEPS_PER_TURN,
  MIN_TOOL_STEPS_PER_TURN,
  type AgentBackendStatus,
  type AppSettings,
  type AttachmentToken,
  type BackendId,
  type Bot,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type DiffAnnotationRef,
  type Group,
  type HandoffCapsule,
  type McpServerSummary,
  type MemoryEntry,
  type MessageAttachment,
  type NeedsYouEntry,
  type QueryRequest,
  type QueryResponse,
  type QuotaWindow,
  type ServiceView,
  type SessionId,
  type SessionSummary,
  type Sha256Hex,
  type SkillManifestSummary,
  type SteerCapability,
  type SteerDisposition,
  type StreamPayload,
  type StreamTopic,
  type TurnDiffSnapshot,
  type UpgradeStatusSnapshot,
} from '@hexagon/protocol-ts'
import {
  DEMO_GITHUB_AVATAR_HASH,
  applyDemoDispatchReadiness,
  applyDemoPromptCacheDefaults,
  applyDemoSteerCapabilityDefaults,
  demoSha256Hex,
} from './demoW3Seed'
import { DemoW33aController } from './demoW33a'
import { DemoW33bController } from './demoW33b'
import { DemoW34aController } from './demo/w34aHandlers'
import { DemoW34bController } from './demoW34bHandlers'
import { DemoW35Controller } from './demoW35Handlers'
import {
  demoConsumeComposerTokens,
  demoPasteComposerImage,
  demoPickAvatarImage,
  demoPickComposerAttachments,
  demoRequestSystemPermission,
  makeDefaultAppSettings,
  makeDefaultSystemPermissions,
  type DemoShellTokenHost,
  type DemoStagedTokenRecord,
} from './demoW3Shell'
import {
  ProtocolErrorException,
  type ApplyAppUpdateRestartArgs,
  type ApplyAppUpdateRestartOutcome,
  type DesktopAttachmentBatch,
  type DesktopFileActionArgs,
  type DesktopNotificationContext,
  type DesktopPickedAttachment,
  type RestartDaemonResult,
  type ShellPathStatus,
  type SystemPermissionKind,
  type SystemPermissionRow,
  type ThirdPartyNotices,
} from './client'

export interface DemoW3HostContext {
  sessions: Map<SessionId, CanonicalSessionSnapshot>
  backends: AgentBackendStatus[]
  turnDiffs: Map<SessionId, TurnDiffSnapshot>
  bots: Bot[]
  groups: Group[]
  services: ServiceView[]
  mcpServers: McpServerSummary[]
  skillManifests: SkillManifestSummary[]
  memories: MemoryEntry[]
  needsYouEntries: NeedsYouEntry[]
  nextId: (prefix: string) => string
  nowMs: () => number
  requireSession: (id: SessionId) => CanonicalSessionSnapshot
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  nextStreamSeq: () => number
  bytesToBase64: (bytes: Uint8Array) => string
  demoPngBytes: Uint8Array
  getQuotaWindows?: () => QuotaWindow[]
  getUpgradeStatus?: () => UpgradeStatusSnapshot
  setUpgradeStatus?: (status: UpgradeStatusSnapshot) => void
  bumpDaemonEpoch?: () => number
}

export class DemoW3Controller {
  appSettings: AppSettings = { ...makeDefaultAppSettings(), native_execution_mode: 'tier2_local_login_direct' }
  systemPermissions: SystemPermissionRow[] = makeDefaultSystemPermissions()
  shellPathStatus: ShellPathStatus = { status: 'loaded', directory_count: 8 }
  lastNotificationContext: DesktopNotificationContext = { sessionId: null, muteTurn: false, muteNeedsYou: false }
  cancelledBatchIds: string[] = []
  lastFileAction: { kind: 'reveal_in_finder' | 'open_with'; args: DesktopFileActionArgs } | null = null

  private stagedTokens = new Map<AttachmentToken, DemoStagedTokenRecord>()
  private avatarBlobs = new Map<Sha256Hex, { mimeType: string; bytes: Uint8Array }>()
  private previewBlobs = new Map<Sha256Hex, { mimeType: string; bytes: Uint8Array }>()
  private readonly host: DemoW3HostContext
  public readonly w33a: DemoW33aController
  public readonly w33b: DemoW33bController
  public readonly w34a: DemoW34aController
  public readonly w34b: DemoW34bController
  public readonly w35: DemoW35Controller

  constructor(host: DemoW3HostContext) {
    this.host = host
    applyDemoPromptCacheDefaults(host.sessions)
    applyDemoSteerCapabilityDefaults(host.backends)
    this.w33a = new DemoW33aController({
      backends: host.backends,
      turnDiffs: host.turnDiffs,
      nowMs: host.nowMs,
      requireSession: host.requireSession,
      emit: host.emit,
      nextStreamSeq: host.nextStreamSeq,
    })
    this.w33b = new DemoW33bController({
      sessions: host.sessions,
      mcpServers: host.mcpServers,
      stagedTokens: this.stagedTokens,
      nextId: host.nextId,
      nowMs: host.nowMs,
      requireSession: host.requireSession,
    })
    this.w34a = new DemoW34aController({
      nowMs: host.nowMs,
      nextId: host.nextId,
      emit: host.emit,
      sessions: host.sessions,
      bots: host.bots,
      groups: host.groups,
      services: host.services,
      mcpServers: host.mcpServers,
      skillManifests: host.skillManifests,
      getAppSettings: () => this.appSettings,
      getQuotaWindows: host.getQuotaWindows,
      getUpgradeStatus: host.getUpgradeStatus,
      setUpgradeStatus: host.setUpgradeStatus,
      bumpDaemonEpoch: host.bumpDaemonEpoch,
    })
    this.w34b = new DemoW34bController({
      nowMs: host.nowMs,
      emit: host.emit,
      getSystemPermissions: () => this.systemPermissions,
    })
    this.w35 = new DemoW35Controller({
      backends: host.backends,
      bots: host.bots,
      groups: host.groups,
      memories: host.memories,
      nextId: host.nextId,
      nowMs: host.nowMs,
      emit: host.emit,
      startVoiceCapture: () => this.w34b.startVoiceCapture(),
    })
    const seedPreviewHash = demoSha256Hex('demo-preview-png')
    this.previewBlobs.set(seedPreviewHash, { mimeType: 'image/png', bytes: host.demoPngBytes })
    this.avatarBlobs.set(DEMO_GITHUB_AVATAR_HASH, { mimeType: 'image/png', bytes: host.demoPngBytes })
  }

  setBackendSteerCapability(backendId: BackendId, capability: SteerCapability): void {
    this.w33a.setBackendSteerCapability(backendId, capability)
  }

  setNextSteerDisposition(disposition: SteerDisposition | null, reason: string | null = null): void {
    this.w33a.setNextSteerDisposition(disposition, reason)
  }

  mutateTurnDiffFileSha(sessionId: SessionId, relPath: string, newSha?: Sha256Hex): Sha256Hex {
    return this.w33a.mutateTurnDiffFileSha(sessionId, relPath, newSha)
  }

  recordSentDiffAnnotations(sessionId: SessionId, annotations: DiffAnnotationRef[]): void {
    this.w33a.recordSentDiffAnnotations(sessionId, annotations)
  }

  private tokenHost(): DemoShellTokenHost {
    return {
      nextId: this.host.nextId,
      demoPngBytes: this.host.demoPngBytes,
      stagedTokens: this.stagedTokens,
      previewBlobs: this.previewBlobs,
    }
  }

  private sliceChunk(
    blob: { mimeType: string; bytes: Uint8Array },
    offset: number,
    maxBytes: number,
  ) {
    const safeMax = Math.min(Math.max(1, maxBytes), MAX_MEDIA_CHUNK_BYTES)
    const start = Math.min(Math.max(0, offset), blob.bytes.length)
    const end = Math.min(blob.bytes.length, start + safeMax)
    const slice = blob.bytes.subarray(start, end)
    const done = end >= blob.bytes.length
    return {
      mime_type: blob.mimeType,
      total_bytes: blob.bytes.length,
      offset: start,
      data_base64: this.host.bytesToBase64(slice),
      next_offset: done ? null : end,
      done,
    }
  }

  /** Consumes host-minted or draft-persisted resend attachment tokens and returns authoritative `staged_asset` entries. */
  consumeComposerTokens(sessionId: SessionId, tokens: AttachmentToken[]): MessageAttachment[] {
    const out: MessageAttachment[] = []
    for (const tok of tokens) {
      const fromResend = this.w33b.consumeResendToken(sessionId, tok)
      if (fromResend) out.push(fromResend)
      else out.push(...demoConsumeComposerTokens(this.tokenHost(), sessionId, [tok]))
    }
    return out
  }

  /** Handles Wave 3.2A / D41 queries; returns `null` when unhandled so DemoTransport continues. */
  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'get_app_settings':
        return {
          op: 'app_settings',
          settings: {
            ...this.appSettings,
            spend_guardrails: this.appSettings.spend_guardrails
              ? { ...this.appSettings.spend_guardrails }
              : undefined,
            image_generation_route: this.appSettings.image_generation_route
              ? { ...this.appSettings.image_generation_route }
              : null,
          },
        }

      case 'read_avatar': {
        const blob = this.avatarBlobs.get(req.avatar_hash)
        if (!blob) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Avatar ${req.avatar_hash} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return {
          op: 'avatar_chunk',
          avatar_hash: req.avatar_hash,
          ...this.sliceChunk(blob, req.offset, req.max_bytes),
        }
      }

      case 'read_attachment_preview': {
        const blob = this.previewBlobs.get(req.preview_hash)
        if (!blob) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Attachment preview ${req.preview_hash} not found`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        return {
          op: 'attachment_preview_chunk',
          preview_hash: req.preview_hash,
          ...this.sliceChunk(blob, req.offset, req.max_bytes),
        }
      }

      default:
        return this.w33b.handleQuery(req) ?? this.w34a.handleQuery(req) ?? this.w34b.handleQuery(req) ?? this.w35.handleQuery(req)
    }
  }

  /** Handles Wave 3.2A / D41 commands; returns `null` when unhandled so DemoTransport continues. */
  handleCommand(req: CommandRequest): CommandResponse | null {
    const ts = this.host.nowMs()
    switch (req.op) {
      case 'update_session_meta': {
        const snap = this.host.requireSession(req.session_id)
        if (req.title != null && req.title.trim().length > 0) {
          snap.summary.title = req.title.trim()
        }
        if (req.pinned != null) {
          snap.summary.pinned = req.pinned
        }
        if (req.archived != null) {
          snap.summary.archived = req.archived
        }
        snap.summary.updated_at_ms = ts
        return { op: 'session_meta_updated', summary: { ...snap.summary } }
      }

      case 'set_session_permission_mode': {
        const snap = this.host.requireSession(req.session_id)
        snap.summary.permission_mode = req.mode
        snap.summary.updated_at_ms = ts
        return {
          op: 'session_permission_mode_updated',
          session_id: req.session_id,
          mode: req.mode,
        }
      }

      case 'handoff_session': {
        const prev = this.host.requireSession(req.session_id)
        const nextId = this.host.nextId('sess')
        const summary: SessionSummary = {
          ...prev.summary,
          session_id: nextId,
          title: req.focus_hint?.trim()
            ? `${prev.summary.title} · ${req.focus_hint.trim().slice(0, 28)}`
            : `${prev.summary.title} (Handoff)`,
          last_seq: 1,
          is_running: false,
          parent_session_id: prev.summary.session_id,
          created_at_ms: ts,
          updated_at_ms: ts,
        }
        const capsule: HandoffCapsule = {
          from_backend_id: 'claude-code',
          from_model_id: 'claude-sonnet-4-5',
          to_backend_id: 'claude-code',
          to_model_id: 'claude-sonnet-4-5',
          to_effort: null,
          goal_summary: req.focus_hint?.trim() || `Continued from ${prev.summary.title}`,
          modified_files: ['src/transport/client.ts'],
          verified_checks: ['typecheck'],
          open_constraints: [],
          synced_through_seq: prev.head_seq,
          created_at_ms: ts,
        }
        this.host.sessions.set(nextId, {
          summary,
          from_seq: 0,
          head_seq: 1,
          truncated: false,
          entries: [
            {
              seq: 1,
              session_id: nextId,
              timestamp_ms: ts,
              kind: {
                kind: 'system_notice',
                code: null,
                message: `Handoff capsule carried forward: ${capsule.goal_summary}`,
                severity: 'info',
              },
            },
          ],
          active_turns: [],
          active_cua: null,
          context_usage: {
            used_tokens: 12_400,
            window_tokens: prev.context_usage?.window_tokens ?? 200_000,
            auto_compact_threshold_pct: prev.context_usage?.auto_compact_threshold_pct ?? 80,
            breakdown: {
              system_rules: 3_200,
              mcp_schemas: 2_100,
              memory: 1_800,
              conversation: 3_300,
              output_reserve: 2_000,
            },
          },
        })
        return { op: 'session_handed_off', summary, capsule }
      }

      case 'resolve_tool_approval': {
        const snap = this.host.requireSession(req.session_id)
        for (const entry of snap.entries) {
          if (entry.kind.kind === 'assistant_message') {
            for (const rec of entry.kind.tool_receipts) {
              if (rec.payload?.kind === 'approval' && rec.payload.approval_id === req.approval_id) {
                rec.payload = { ...rec.payload, resolution: req.resolution }
                rec.status = req.resolution === 'rejected' ? 'failed' : 'committed'
              }
            }
          }
        }
        const nyIdx = this.host.needsYouEntries.findIndex(
          (e) => e.detail.kind === 'tool_approval' && e.detail.approval_id === req.approval_id,
        )
        if (nyIdx >= 0) {
          this.host.needsYouEntries.splice(nyIdx, 1)
        }
        return {
          op: 'tool_approval_resolved',
          session_id: req.session_id,
          approval_id: req.approval_id,
          resolution: req.resolution,
          resolved_at_ms: ts,
        }
      }

      case 'set_context_policy': {
        const snap = this.host.requireSession(req.session_id)
        if (
          req.auto_compact_threshold_pct != null &&
          (req.auto_compact_threshold_pct < 50 || req.auto_compact_threshold_pct > 90)
        ) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Auto-compact threshold must be between 50% and 90%',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const cur = snap.context_usage ?? {
          used_tokens: 48_000,
          window_tokens: 200_000,
          breakdown: {
            system_rules: 6_000,
            mcp_schemas: 8_000,
            memory: 4_000,
            conversation: 22_000,
            output_reserve: 8_000,
          },
        }
        snap.context_usage = {
          ...cur,
          auto_compact_threshold_pct:
            req.auto_compact_threshold_pct !== undefined
              ? req.auto_compact_threshold_pct
              : cur.auto_compact_threshold_pct,
          working_budget_tokens:
            req.working_budget_tokens !== undefined ? req.working_budget_tokens : cur.working_budget_tokens,
        }
        return {
          op: 'context_policy_updated',
          session_id: req.session_id,
          auto_compact_threshold_pct: snap.context_usage.auto_compact_threshold_pct ?? null,
          working_budget_tokens: snap.context_usage.working_budget_tokens ?? null,
        }
      }

      case 'upload_avatar': {
        const rec = this.stagedTokens.get(req.attachment_token)
        if (!rec || rec.purpose !== 'avatar_upload') {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Invalid or mismatched avatar attachment_token',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        this.stagedTokens.delete(req.attachment_token)
        const hash = demoSha256Hex(`${req.attachment_token}:${ts}`)
        this.avatarBlobs.set(hash, { mimeType: rec.mimeType, bytes: rec.bytes })
        const spec = { hash, mime_type: rec.mimeType, updated_at_ms: ts }
        const target = req.target
        if (target.kind === 'bot') {
          const bot = this.host.bots.find((b) => b.bot_id === target.bot_id)
          if (bot) bot.avatar = spec
        } else {
          const grp = this.host.groups.find((g) => g.group_id === target.group_id)
          if (grp) grp.avatar = spec
        }
        return { op: 'avatar_updated', target, avatar: spec }
      }

      case 'delete_avatar': {
        const target = req.target
        if (target.kind === 'bot') {
          const bot = this.host.bots.find((b) => b.bot_id === target.bot_id)
          if (bot) bot.avatar = null
        } else {
          const grp = this.host.groups.find((g) => g.group_id === target.group_id)
          if (grp) grp.avatar = null
        }
        return { op: 'avatar_deleted', target }
      }

      case 'set_image_generation_route': {
        this.appSettings = {
          ...this.appSettings,
          image_generation_route: req.route ?? null,
        }
        for (const svc of this.host.services) {
          svc.is_image_generation = Boolean(req.route && svc.id === req.route.service_id)
        }
        return { op: 'image_generation_route_updated', route: req.route ?? null }
      }

      case 'generate_avatar': {
        if (!this.appSettings.image_generation_route) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'No dedicated AI image generation route is configured. Configure one in Settings -> Providers first.',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const hash = demoSha256Hex(`gen-avatar:${req.prompt ?? ''}:${ts}`)
        this.avatarBlobs.set(hash, { mimeType: 'image/png', bytes: this.host.demoPngBytes })
        const spec = { hash, mime_type: 'image/png', updated_at_ms: ts }
        const target = req.target
        if (target.kind === 'bot') {
          const bot = this.host.bots.find((b) => b.bot_id === target.bot_id)
          if (bot) bot.avatar = spec
        } else {
          const grp = this.host.groups.find((g) => g.group_id === target.group_id)
          if (grp) grp.avatar = spec
        }
        return { op: 'avatar_updated', target, avatar: spec }
      }

      case 'update_app_settings': {
        const p = req.patch
        if (
          p.spend_guardrails?.max_tool_steps_per_turn != null &&
          (p.spend_guardrails.max_tool_steps_per_turn < MIN_TOOL_STEPS_PER_TURN ||
            p.spend_guardrails.max_tool_steps_per_turn > MAX_TOOL_STEPS_PER_TURN)
        ) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: `max_tool_steps_per_turn must be in ${MIN_TOOL_STEPS_PER_TURN}..=${MAX_TOOL_STEPS_PER_TURN}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const next: AppSettings = { ...this.appSettings }
        if (p.default_autonomy_tier != null) next.default_autonomy_tier = p.default_autonomy_tier
        if (p.apfs_external_cache_enabled != null) next.apfs_external_cache_enabled = p.apfs_external_cache_enabled
        if (p.require_hook_sha256_verification != null) {
          next.require_hook_sha256_verification = p.require_hook_sha256_verification
        }
        if (p.anti_poisoning_guard_enabled != null) next.anti_poisoning_guard_enabled = p.anti_poisoning_guard_enabled
        if (p.update_check_cadence != null) next.update_check_cadence = p.update_check_cadence
        if (p.low_battery_guard_enabled != null) next.low_battery_guard_enabled = p.low_battery_guard_enabled
        if (p.completion_sound_enabled != null) next.completion_sound_enabled = p.completion_sound_enabled
        if (p.default_auto_compact_threshold_pct != null) {
          next.default_auto_compact_threshold_pct = p.default_auto_compact_threshold_pct
        }
        if (p.send_shortcut_mode != null) next.send_shortcut_mode = p.send_shortcut_mode
        if (p.spend_guardrails != null) next.spend_guardrails = { ...p.spend_guardrails }
        if (p.close_to_tray != null) next.close_to_tray = p.close_to_tray
        if (p.launch_at_login != null) next.launch_at_login = p.launch_at_login
        if (p.preferred_editor != null) {
          next.preferred_editor = p.preferred_editor.op === 'set' ? p.preferred_editor.value : null
        }
        if (p.preferred_terminal != null) {
          next.preferred_terminal = p.preferred_terminal.op === 'set' ? p.preferred_terminal.value : null
        }
        if (p.voice !== undefined) {
          next.voice = p.voice ? { ...p.voice } : undefined
        }
        if (p.native_execution_mode != null) {
          next.native_execution_mode = 'tier2_local_login_direct'
          applyDemoDispatchReadiness(this.host.backends, 'tier2_local_login_direct')
        }
        this.appSettings = next
        return { op: 'app_settings_updated', settings: { ...next } }
      }

      case 'add_mcp_server': {
        if (!req.name.trim()) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'MCP server name cannot be empty',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const srv: McpServerSummary = {
          server_id: this.host.nextId('mcp'),
          name: req.name.trim(),
          server_fingerprint: demoSha256Hex(req.name.trim()),
          workspace_scope_id: req.workspace_scope_id ?? null,
          enabled: true,
          shared_across_sessions: req.shared_across_sessions ?? true,
          state: { kind: 'dormant' },
          cached_tool_count: 0,
          cached_tools: [],
          idle_timeout_ms: req.idle_timeout_ms ?? 300_000,
          scale_to_zero_remaining_ms: null,
          observed_rss_bytes: 0,
          max_rss_bytes: req.max_rss_bytes ?? 256 * 1024 * 1024,
          spawn_count: 0,
          secret_refs: req.secret_refs ?? [],
        }
        this.host.mcpServers.push(srv)
        return { op: 'mcp_server_added', server: { ...srv } }
      }

      case 'remove_mcp_server': {
        const idx = this.host.mcpServers.findIndex((s) => s.server_id === req.server_id)
        if (idx >= 0) this.host.mcpServers.splice(idx, 1)
        return { op: 'mcp_server_removed', server_id: req.server_id }
      }

      case 'create_skill': {
        const name = req.name.trim()
        if (!name || name.includes(':') || !req.body_markdown.trim()) {
          throw new ProtocolErrorException({
            code: 'validation_failed',
            message: 'Skill name must be non-empty without ":" and body cannot be blank',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const skill: SkillManifestSummary = {
          name,
          trigger_description: req.trigger_description.trim() || name,
          scope: req.scope,
          content_digest: demoSha256Hex(`${name}:${req.body_markdown}`),
          revision: 1,
          slash_command: req.slash_command ?? null,
          lifecycle_hook: req.lifecycle_hook ?? null,
        }
        this.host.skillManifests.push(skill)
        return { op: 'skill_created', skill: { ...skill } }
      }

      case 'dedupe_memories': {
        const seen = new Map<string, number>()
        const toRemove = new Set<string>()
        for (const m of this.host.memories) {
          if (m.tombstoned_at_ms != null) continue
          const key = `${m.scope.kind}:${m.kind}:${m.content.trim().toLowerCase()}`
          if (seen.has(key)) {
            toRemove.add(m.memory_id)
          } else {
            seen.set(key, 1)
          }
        }
        if (!req.dry_run && toRemove.size > 0) {
          for (let i = this.host.memories.length - 1; i >= 0; i -= 1) {
            if (toRemove.has(this.host.memories[i].memory_id)) {
              this.host.memories.splice(i, 1)
            }
          }
        }
        return {
          op: 'memories_deduped',
          removed_count: toRemove.size,
          merged_count: 0,
          dry_run: Boolean(req.dry_run),
        }
      }

      default:
        return (
          this.w33b.handleCommand(req) ??
          this.w33a.handleCommand(req) ??
          this.w34a.handleCommand(req) ??
          this.w34b.handleCommand(req) ??
          this.w35.handleCommand(req)
        )
    }
  }

  // --- Desktop Shell Invokes (Demo mode parity with frozen R5 contract) ---

  pickComposerAttachments(sessionId: SessionId): DesktopAttachmentBatch {
    return demoPickComposerAttachments(this.tokenHost(), sessionId)
  }

  pasteComposerImage(sessionId: SessionId): DesktopAttachmentBatch {
    return demoPasteComposerImage(this.tokenHost(), sessionId)
  }

  pickAvatarImage(): DesktopPickedAttachment {
    return demoPickAvatarImage(this.tokenHost())
  }

  cancelMediaBatch(batchId: string): void {
    this.cancelledBatchIds.push(batchId)
  }

  revealInFinder(args: DesktopFileActionArgs): void {
    this.lastFileAction = { kind: 'reveal_in_finder', args }
  }

  openWith(args: DesktopFileActionArgs): void {
    this.lastFileAction = { kind: 'open_with', args }
  }

  setNotificationContext(ctx: DesktopNotificationContext): void {
    this.lastNotificationContext = {
      sessionId: ctx.sessionId,
      muteTurn: ctx.muteTurn ?? false,
      muteNeedsYou: ctx.muteNeedsYou ?? false,
    }
  }

  getSystemPermissionsStatus(): SystemPermissionRow[] {
    return this.systemPermissions.map((r) => ({ ...r }))
  }

  requestSystemPermission(kind: SystemPermissionKind): SystemPermissionRow {
    return demoRequestSystemPermission(this.systemPermissions, kind)
  }

  getShellPathStatus(): ShellPathStatus {
    return { ...this.shellPathStatus }
  }

  openInEditor(args: DesktopFileActionArgs): void {
    this.w34a.openInEditor(args)
  }

  openInTerminal(args: DesktopFileActionArgs): void {
    this.w34a.openInTerminal(args)
  }

  restartDaemon(): RestartDaemonResult {
    return this.w34a.restartDaemon()
  }

  applyAppUpdateRestart(args: ApplyAppUpdateRestartArgs): ApplyAppUpdateRestartOutcome {
    return this.w34a.applyAppUpdateRestart(args)
  }

  readThirdPartyNotices(): ThirdPartyNotices {
    return this.w34a.readThirdPartyNotices()
  }

  dispose(): void {
    this.w34a.dispose()
    this.w34b.dispose()
    this.w35.dispose()
  }
}
