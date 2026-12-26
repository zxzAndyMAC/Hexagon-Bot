// Wave P1-C offline stateful DemoTransport controller:
// - P1-6A: Honest `execution_readiness` enrichment (OpenCode Ready, Devin UnsupportedUpstream — never fake green)
// - P1-6B: D61 single-writer Chat <-> Native CLI lease FSM, 3-way exit reconciliation (`auth_or_config_only`,
//   `cli_interop_delta` timeline emission, and Claude `--system-prompt-snapshot` rule-drift epoch recommendation)
// - P1-6B: Tier 0 declarative CLI adapter manifests CRUD with full `cli_interop.rs` validation.
import type {
  AgentBackendStatus,
  BackendExecutionReadiness,
  BackendId,
  BotId,
  CanonicalSessionSnapshot,
  CliAdapterManifest,
  CliInteropLeaseView,
  CliInteropReconcileSummary,
  CommandRequest,
  CommandResponse,
  ProtocolError,
  QueryRequest,
  QueryResponse,
  SafeU64,
  SessionId,
  StreamPayload,
  StreamTopic,
  UuidV7,
} from '@hexagon/protocol-ts'
import { validateCliAdapterManifestDraft } from '@/stores/enginesD61Slice'
import { ProtocolErrorException } from './client'

export type DemoCliReconcileScenario = 'new_turns' | 'auth_or_config_only' | 'claude_rule_drift'

export interface DemoP1cHostContext {
  nowMs: () => number
  nextStreamSeq: () => SafeU64
  getSnapshot: (sessionId: SessionId) => CanonicalSessionSnapshot | undefined
  resolveBackendForSessionBot: (sessionId: SessionId, botId: BotId) => BackendId
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
}

function makeUuidV7(): UuidV7 {
  const b = new Uint8Array(16)
  const ms = Date.now()
  b[0] = Math.floor(ms / 0x10000000000) & 0xff
  b[1] = Math.floor(ms / 0x100000000) & 0xff
  b[2] = (ms >>> 24) & 0xff
  b[3] = (ms >>> 16) & 0xff
  b[4] = (ms >>> 8) & 0xff
  b[5] = ms & 0xff
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(b.subarray(6))
  } else {
    for (let i = 6; i < 16; i += 1) b[i] = Math.floor(Math.random() * 256)
  }
  b[6] = (b[6] & 0x0f) | 0x70
  b[8] = (b[8] & 0x3f) | 0x80
  const hex = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

function protoErr(
  code: ProtocolError['code'],
  message: string,
  details?: string,
): ProtocolErrorException {
  return new ProtocolErrorException({
    code,
    message,
    details,
    retryable: false,
    recovery_action: { kind: 'none' },
  })
}

function seedTier0Manifests(baseTs: number): CliAdapterManifest[] {
  return [
    {
      manifest_id: 'aider-cli',
      display_name: 'Aider CLI',
      bin_path: '/opt/homebrew/bin/aider',
      bin_sha256: null,
      new_args: ['--no-auto-commits'],
      resume_args: ['--restore-chat-history', '--message-file', '{session_id}'],
      session_id_regex: '^[A-Za-z0-9_-]+$',
      transcript_glob: '.aider.chat.history.md',
      env_allowlist: ['LANG', 'LC_ALL'],
      supports_slash_escape: true,
      enabled: true,
      updated_at_ms: baseTs,
    },
  ]
}

export class DemoP1cController {
  private readonly ctx: DemoP1cHostContext
  private leasesBySession = new Map<SessionId, CliInteropLeaseView>()
  private manifests = new Map<string, CliAdapterManifest>()
  private nextReconcileScenarioBySession = new Map<SessionId, DemoCliReconcileScenario>()
  private readinessOverrides = new Map<BackendId, BackendExecutionReadiness>()
  private ptyCounter = 0

  constructor(ctx: DemoP1cHostContext) {
    this.ctx = ctx
    this.reset()
  }

  reset(): void {
    this.leasesBySession.clear()
    this.nextReconcileScenarioBySession.clear()
    this.readinessOverrides.clear()
    this.manifests.clear()
    this.ptyCounter = 0
    for (const m of seedTier0Manifests(this.ctx.nowMs())) {
      this.manifests.set(m.manifest_id, { ...m })
    }
  }

  /** Test/demo helper: override `execution_readiness` for a backend (stateful, cleared on reset). */
  setBackendExecutionReadiness(backendId: BackendId, readiness: BackendExecutionReadiness): void {
    this.readinessOverrides.set(backendId, readiness)
  }

  /** Test/demo helper: configure the next exit reconciliation outcome for a session. */
  setNextReconcileScenario(sessionId: SessionId, scenario: DemoCliReconcileScenario): void {
    this.nextReconcileScenarioBySession.set(sessionId, scenario)
  }

  /**
   * Projects honest P1-6A `execution_readiness` onto the 5 baseline demo backends while
   * preserving exact count & fixtures (`1/5 ready`, `1 verifying`, `4 need action`, `blocked_signature`).
   */
  enrichBackends(backends: AgentBackendStatus[]): AgentBackendStatus[] {
    return backends.map((b) => {
      const override = this.readinessOverrides.get(b.backend_id)
      if (override) {
        return { ...b, execution_readiness: override }
      }
      if (b.execution_readiness !== undefined) return b
      if (b.backend_id === 'claude-code') {
        return { ...b, execution_readiness: { kind: 'ready' as const } }
      }
      if (b.backend_id === 'codex-acp') {
        return {
          ...b,
          execution_readiness: {
            kind: 'auth_required' as const,
            login_hint: 'Run codex login in your local terminal to authenticate.',
          },
        }
      }
      if (b.backend_id === 'gemini-cli') {
        return { ...b, execution_readiness: { kind: 'install_required' as const } }
      }
      return b
    })
  }

  /**
   * Sample P1-6A OpenCode (Ready) + Devin (UnsupportedUpstream — never fake green, never cloud `wss://`)
   * statuses for isolated P1-C readiness verification and offline demos.
   */
  getOpenCodeAndDevinSamples(): AgentBackendStatus[] {
    const baseTs = this.ctx.nowMs()
    const openCode: AgentBackendStatus = {
      backend_id: 'opencode-acp',
      host_id: { kind: 'local_host' },
      display_name: 'OpenCode',
      kind: 'acp',
      brand_key: 'opencode',
      product_icon_key: 'opencode',
      capabilities: {
        streaming: true,
        native_tools: true,
        mcp_injection: true,
        session_resume: true,
        multimodal_vision: false,
        exact_usage_tokens: true,
        quota_probe: false,
        cua_compatible: false,
        cancel_inflight: true,
      },
      orthogonal: {
        installation: {
          kind: 'available',
          resolved_path: '/opt/homebrew/bin/opencode',
          version: '1.1.31',
          binary_fingerprint: 'sha256:opencode1131',
        },
        auth: 'authenticated',
        protocol: { kind: 'acp' },
        profile_name: 'default',
        driver_version: '0.3.8',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: baseTs,
      },
      ui_status: {
        primary: 'ready',
        sub_badges: [],
        cooling_down_until_ms: null,
      },
      available_models: ['qwen3-coder', 'claude-sonnet-4-5'],
      quota: null,
      credential_handle_id: null,
      dispatch_readiness: 'ready_direct',
      execution_readiness: this.readinessOverrides.get('opencode-acp') ?? { kind: 'ready' },
    }
    const devin: AgentBackendStatus = {
      backend_id: 'devin-acp',
      host_id: { kind: 'local_host' },
      display_name: 'Devin CLI',
      kind: 'acp',
      brand_key: 'devin',
      product_icon_key: 'devin',
      capabilities: {
        streaming: false,
        native_tools: false,
        mcp_injection: false,
        session_resume: false,
        multimodal_vision: false,
        exact_usage_tokens: false,
        quota_probe: false,
        cua_compatible: false,
        cancel_inflight: false,
      },
      orthogonal: {
        installation: {
          kind: 'available',
          resolved_path: '/Users/demo/.local/bin/devin',
          version: '0.4.2',
          binary_fingerprint: 'sha256:devin042',
        },
        auth: 'unknown',
        protocol: { kind: 'incompatible', detail: 'Shared devin daemon isolation unverified' },
        profile_name: null,
        driver_version: '0.3.8',
        privilege_boundary: 'local_user_privilege',
        inspected_at_ms: baseTs,
      },
      ui_status: {
        primary: 'not_installed',
        sub_badges: ['protocol_incompatible'],
        cooling_down_until_ms: null,
      },
      available_models: [],
      quota: null,
      credential_handle_id: null,
      dispatch_readiness: 'not_installed',
      execution_readiness: this.readinessOverrides.get('devin-acp') ?? {
        kind: 'unsupported_upstream',
        reason: 'Shared devin daemon isolation unverified',
      },
    }
    return [openCode, devin]
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'get_cli_interop_lease': {
        const lease = this.leasesBySession.get(req.session_id) ?? null
        return {
          op: 'cli_interop_lease_detail',
          session_id: req.session_id,
          lease: lease ? { ...lease } : null,
        }
      }
      case 'list_cli_adapter_manifests': {
        const manifests = [...this.manifests.values()].map((m) => ({
          ...m,
          new_args: [...(m.new_args ?? [])],
          resume_args: [...(m.resume_args ?? [])],
          env_allowlist: [...(m.env_allowlist ?? [])],
        }))
        return {
          op: 'cli_adapter_manifest_list',
          manifests,
        }
      }
      default:
        return null
    }
  }

  handleCommand(req: CommandRequest, ts: number): CommandResponse | null {
    switch (req.op) {
      case 'switch_to_cli_pty': {
        const existing = this.leasesBySession.get(req.session_id)
        if (existing && existing.state && existing.state !== 'structured_active') {
          throw protoErr(
            'conflict',
            'A single-writer CLI lease is already active for this session',
          )
        }
        if (req.manifest_id && !this.manifests.has(req.manifest_id)) {
          throw protoErr('not_found', `Unknown Tier 0 CLI manifest: ${req.manifest_id}`)
        }
        const backendId = req.manifest_id
          ? `tier0:${req.manifest_id}`
          : this.ctx.resolveBackendForSessionBot(req.session_id, req.bot_id)
        this.ptyCounter += 1
        const lease: CliInteropLeaseView = {
          lease_id: makeUuidV7(),
          session_id: req.session_id,
          bot_id: req.bot_id,
          backend_id: backendId,
          native_session_id: `native-${req.session_id.slice(0, 8)}`,
          state: 'cli_pty_owner',
          handoff_mode: 'exclusive_lease_handoff',
          pty_session_id: `pty-cli-${this.ptyCounter}`,
          started_at_ms: ts,
          reconciled_at_ms: null,
          last_reconcile: existing?.last_reconcile ?? null,
        }
        this.leasesBySession.set(req.session_id, lease)
        return { op: 'cli_pty_switched', lease: { ...lease } }
      }

      case 'reconcile_cli_pty_exit': {
        const existing = this.leasesBySession.get(req.session_id)
        if (!existing || existing.lease_id !== req.lease_id) {
          throw protoErr('not_found', `Active CLI interop lease not found: ${req.lease_id}`)
        }
        const scenario = this.nextReconcileScenarioBySession.get(req.session_id) ?? 'new_turns'
        this.nextReconcileScenarioBySession.delete(req.session_id)

        const snap = this.ctx.getSnapshot(req.session_id)
        const nextEntrySeq = snap
          ? (snap.entries.reduce((max, e) => Math.max(max, e.seq), 0) + 1)
          : 1

        let summary: CliInteropReconcileSummary
        if (scenario === 'auth_or_config_only') {
          summary = {
            lease_id: existing.lease_id,
            auth_or_config_only: true,
            new_turns_detected: 0,
            goal: null,
            edits: [],
            pending: [],
            auth_changed: true,
            claude_context_epoch_recommended: false,
            synced_through_seq: snap?.head_seq ?? null,
            timeline_entry_seq: null,
            reconciled_at_ms: ts,
          }
        } else {
          const isClaudeDrift = scenario === 'claude_rule_drift'
          summary = {
            lease_id: existing.lease_id,
            auth_or_config_only: false,
            new_turns_detected: 2,
            goal: isClaudeDrift
              ? 'Updated workspace CLAUDE.md rules and verified permission policy in native CLI.'
              : 'Resolved build diagnostics and updated implementation in native CLI.',
            edits: isClaudeDrift ? ['CLAUDE.md', 'src/policy.ts'] : ['src/index.ts'],
            pending: ['Run full test verification'],
            auth_changed: false,
            claude_context_epoch_recommended: isClaudeDrift,
            synced_through_seq: nextEntrySeq,
            timeline_entry_seq: nextEntrySeq,
            reconciled_at_ms: ts,
          }
          if (snap) {
            snap.entries.push({
              session_id: req.session_id,
              seq: nextEntrySeq,
              timestamp_ms: ts,
              kind: {
                kind: 'cli_interop_delta',
                lease_id: existing.lease_id,
                backend_id: existing.backend_id,
                handoff_mode: existing.handoff_mode ?? 'exclusive_lease_handoff',
                summary,
              },
            })
            snap.head_seq = Math.max(snap.head_seq, nextEntrySeq)
            snap.summary.updated_at_ms = ts
          }
        }

        const updatedLease: CliInteropLeaseView = {
          ...existing,
          state: 'structured_active',
          pty_session_id: null,
          reconciled_at_ms: ts,
          last_reconcile: summary,
        }
        this.leasesBySession.set(req.session_id, updatedLease)
        return {
          op: 'cli_pty_exit_reconciled',
          lease: { ...updatedLease },
          summary: { ...summary },
        }
      }

      case 'upsert_cli_adapter_manifest': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr(
            'unauthorized',
            'Renderer MUST NOT supply forged host_approval_receipt_id on upsert_cli_adapter_manifest',
          )
        }
        const validationErr = validateCliAdapterManifestDraft(req.manifest)
        if (validationErr) {
          throw protoErr(
            'validation_failed',
            `Invalid Tier 0 CLI manifest (${validationErr.field}: ${validationErr.code})`,
          )
        }
        const saved: CliAdapterManifest = {
          manifest_id: req.manifest.manifest_id,
          display_name: req.manifest.display_name.trim(),
          bin_path: req.manifest.bin_path,
          bin_sha256: req.manifest.bin_sha256 ?? null,
          new_args: [...(req.manifest.new_args ?? [])],
          resume_args: [...(req.manifest.resume_args ?? [])],
          session_id_regex: req.manifest.session_id_regex ?? null,
          transcript_glob: req.manifest.transcript_glob ?? null,
          env_allowlist: [...(req.manifest.env_allowlist ?? [])],
          supports_slash_escape: Boolean(req.manifest.supports_slash_escape),
          enabled: req.manifest.enabled ?? true,
          updated_at_ms: ts,
        }
        this.manifests.set(saved.manifest_id, saved)
        return { op: 'cli_adapter_manifest_saved', manifest: { ...saved } }
      }

      case 'delete_cli_adapter_manifest': {
        if (!this.manifests.has(req.manifest_id)) {
          throw protoErr('not_found', `Tier 0 CLI manifest not found: ${req.manifest_id}`)
        }
        this.manifests.delete(req.manifest_id)
        return { op: 'cli_adapter_manifest_deleted', manifest_id: req.manifest_id }
      }

      default:
        return null
    }
  }
}
