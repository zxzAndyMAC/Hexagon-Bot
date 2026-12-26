// Wave P1-B offline stateful DemoTransport controller (External MCP + OAuth 2.1 + User Hooks
// + In-turn AskWizard + Child QuestionBubble + GroupTask fail-closed Close Guard).
// Zero plaintext OAuth tokens/secrets; canonical lowercase RFC 9562 UUIDv7 IDs throughout.
import {
  DEFAULT_HOOK_TIMEOUT_MS,
  MAX_ASK_WIZARD_QUESTIONS,
  MAX_GROUP_TASK_FORCE_REASON_BYTES,
  MAX_HOOK_ARGS,
  MAX_HOOK_TIMEOUT_MS,
  MIN_HOOK_TIMEOUT_MS,
  containsPlaintextCredential,
  isValidSha256Hex,
  type AskWizardDraftAnswer,
  type AskWizardState,
  type AskWizardView,
  type CommandRequest,
  type CommandResponse,
  type GroupTaskCloseBlockReason,
  type GroupTaskId,
  type HookWorkspaceApproval,
  type McpServerConfig,
  type McpServerId,
  type McpWorkspaceApproval,
  type ProtocolError,
  type QueryRequest,
  type QueryResponse,
  type QuestionBubbleView,
  type SafeU64,
  type SessionId,
  type StreamPayload,
  type StreamTopic,
  type UserToolHookSpec,
  type UuidV7,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException, type McpOAuthStartArgs, type McpOAuthStartOutcome } from './client'

export interface DemoP1bHostContext {
  nowMs: () => number
  nextStreamSeq: () => SafeU64
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
  defaultWorkspaceScopeId: WorkspaceScopeId
  defaultSessionId: SessionId
  appendAuditComment?: (taskId: GroupTaskId, body: string, ts: number) => void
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

function isValidRemoteMcpHttpsUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw)
    if (parsed.protocol !== 'https:') return false
    if (parsed.username || parsed.password || parsed.search || parsed.hash) return false
    if (!parsed.hostname || parsed.hostname.endsWith('.')) return false
    return !containsPlaintextCredential(raw)
  } catch {
    return false
  }
}

function cloneServer(s: McpServerConfig): McpServerConfig {
  return {
    ...s,
    args: [...(s.args ?? [])],
    env_keys: [...(s.env_keys ?? [])],
    oauth_secret_ref: s.oauth_secret_ref ? { ...s.oauth_secret_ref } : null,
    oauth_status: s.oauth_status ? { ...s.oauth_status } : { kind: 'not_required' },
  }
}

function cloneHook(h: UserToolHookSpec): UserToolHookSpec {
  return {
    ...h,
    scope: h.scope.kind === 'workspace' ? { ...h.scope } : { kind: 'user_global' },
    args: [...(h.args ?? [])],
  }
}

function cloneWizard(w: AskWizardView): AskWizardView {
  return {
    ...w,
    questions: w.questions.map((q) => ({
      ...q,
      options: q.options.map((o) => ({ ...o })),
      context_refs: q.context_refs ? q.context_refs.map((r) => ({ ...r })) : [],
    })),
    draft_answers: (w.draft_answers ?? []).map((a) => ({
      ...a,
      selected_option_ids: [...(a.selected_option_ids ?? [])],
    })),
  }
}

function cloneBubble(b: QuestionBubbleView): QuestionBubbleView {
  return {
    ...b,
    evidence_refs: (b.evidence_refs ?? []).map((r) => ({ ...r })),
  }
}

const DEMO_MCP_SHA_PENDING = 'a1'.repeat(32)
const DEMO_MCP_SHA_STALE = 'b2'.repeat(32)
const DEMO_HOOK_SHA_PENDING = 'c3'.repeat(32)

export class DemoP1bController {
  private readonly host: DemoP1bHostContext
  private servers = new Map<McpServerId, McpServerConfig>()
  private mcpApprovals = new Map<string, McpWorkspaceApproval>()
  private hooks = new Map<string, UserToolHookSpec>()
  private hookApprovals = new Map<string, HookWorkspaceApproval>()
  private wizards = new Map<UuidV7, AskWizardView>()
  private bubbles = new Map<UuidV7, QuestionBubbleView>()
  private maxBubbleEpochByTask = new Map<string, SafeU64>()
  private taskCloseBlockers = new Map<GroupTaskId, GroupTaskCloseBlockReason[]>()
  private nextOAuthError: ProtocolError | null = null

  constructor(host: DemoP1bHostContext, baseTs: number) {
    this.host = host
    this.seed(baseTs)
  }

  private seed(baseTs: number): void {
    const scopeId = this.host.defaultWorkspaceScopeId

    this.servers.clear()
    this.servers.set('ext-mcp-linear', {
      server_id: 'ext-mcp-linear',
      display_name: 'Linear Remote MCP',
      transport_kind: 'streamable_http',
      endpoint_or_cmd: 'https://mcp.linear.app/v1',
      args: [],
      env_keys: [],
      oauth_secret_ref: {
        scheme: 'keychain',
        redacted_label: 'keychain:mcp-linear-oauth',
        credential_handle_id: 'kc_mcp_linear',
      },
      protocol_era: 'era20260728',
      oauth_status: {
        kind: 'authorized',
        granted_scopes: ['issues:read'],
        expires_at_ms: baseTs + 3_600_000,
        revocation_epoch: 1,
      },
      revocation_epoch: 1,
      workspace_scope_id: null,
      enabled: true,
      updated_at_ms: baseTs - 60_000,
    })
    this.servers.set('ext-mcp-local-git', {
      server_id: 'ext-mcp-local-git',
      display_name: 'Local Git Helper (Stdio)',
      transport_kind: 'stdio',
      endpoint_or_cmd: '/usr/local/bin/mcp-git-helper',
      args: ['--readonly'],
      env_keys: ['GIT_AUTHOR_NAME'],
      oauth_secret_ref: {
        scheme: 'keychain',
        redacted_label: 'keychain:local-git-token-ref',
        credential_handle_id: 'kc_local_git_ref',
      },
      protocol_era: 'auto',
      oauth_status: { kind: 'not_required' },
      revocation_epoch: 0,
      workspace_scope_id: scopeId,
      enabled: true,
      updated_at_ms: baseTs - 120_000,
    })

    this.mcpApprovals.clear()
    this.mcpApprovals.set(`${scopeId}::.mcp.json`, {
      workspace_scope_id: scopeId,
      rel_path: '.mcp.json',
      dev: 16_777_220,
      ino: 98_421_104,
      sha256: DEMO_MCP_SHA_PENDING,
      status: 'pending_approval',
      approved_at_ms: null,
      approval_receipt_id: null,
      server_names: ['repo-docs', 'design-tokens'],
    })
    this.mcpApprovals.set(`${scopeId}::tools/.mcp.json`, {
      workspace_scope_id: scopeId,
      rel_path: 'tools/.mcp.json',
      dev: 16_777_220,
      ino: 98_421_199,
      sha256: DEMO_MCP_SHA_STALE,
      status: 'stale_digest',
      approved_at_ms: baseTs - 86_400_000,
      approval_receipt_id: null,
      server_names: ['legacy-runner'],
    })

    this.hooks.clear()
    this.hooks.set('hook-pre-guard', {
      hook_id: 'hook-pre-guard',
      scope: { kind: 'user_global' },
      event: 'pre_tool_use',
      tool_matcher_glob: 'bash*',
      path_matcher_glob: 'src/**',
      command: '/usr/local/bin/hex-lint-guard',
      args: ['--strict'],
      timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
      on_failure: 'fail_closed',
      run_async: false,
      enabled: true,
      expected_digest: null,
      description: 'Block destructive shell commands before execution',
    })
    this.hooks.set('hook-post-format', {
      hook_id: 'hook-post-format',
      scope: { kind: 'workspace', workspace_scope_id: scopeId },
      event: 'post_tool_use',
      tool_matcher_glob: 'write_file',
      path_matcher_glob: 'ui/src/**',
      command: '/usr/local/bin/hex-post-audit',
      args: ['--notify'],
      timeout_ms: 4_000,
      on_failure: 'fail_open',
      run_async: true,
      enabled: true,
      expected_digest: null,
      description: 'Log file writes asynchronously after tool completion',
    })

    this.hookApprovals.clear()
    this.hookApprovals.set(`${scopeId}::.hexagon/hooks.json`, {
      workspace_scope_id: scopeId,
      rel_path: '.hexagon/hooks.json',
      dev: 16_777_220,
      ino: 98_422_301,
      sha256: DEMO_HOOK_SHA_PENDING,
      status: 'pending_approval',
      approved_at_ms: null,
      approval_receipt_id: null,
      hook_ids: ['workspace-secret-scan'],
    })

    this.wizards.clear()
    this.bubbles.clear()
    this.maxBubbleEpochByTask.clear()
    this.taskCloseBlockers.clear()
    this.nextOAuthError = null
  }

  reset(): void {
    this.seed(this.host.nowMs())
  }

  /** Test/demo helper: force the next `startMcpOAuth` call to reject with a ProtocolError (e.g. `user_cancelled`). */
  setNextOAuthError(err: ProtocolError | null): void {
    this.nextOAuthError = err
  }

  /** Test/demo helper: configure close-guard block reasons for a given group task. */
  setTaskCloseBlockers(taskId: GroupTaskId, reasons: GroupTaskCloseBlockReason[]): void {
    if (reasons.length === 0) this.taskCloseBlockers.delete(taskId)
    else this.taskCloseBlockers.set(taskId, reasons.map((r) => ({ ...r })))
  }

  /** Test/demo helper: open a wizard and emit `question_wizard_opened` on the session timeline. */
  openWizard(wizard: AskWizardView): AskWizardView {
    const stored = cloneWizard(wizard)
    this.wizards.set(stored.wizard_id, stored)
    const seq = this.host.nextStreamSeq()
    this.host.emit(
      (t) => t.kind === 'session_timeline' && t.session_id === stored.session_id,
      {
        channel: 'session_delta',
        delta: {
          kind: 'question_wizard_opened',
          session_id: stored.session_id,
          turn_id: stored.turn_id,
          wizard: cloneWizard(stored),
          seq,
        },
      },
    )
    return cloneWizard(stored)
  }

  /** Test/demo helper: transition an open wizard to `expired_to_needs_you` while preserving draft answers. */
  expireWizardToNeedsYou(wizardId: UuidV7, needsYouItemId: string): AskWizardView | null {
    const existing = this.wizards.get(wizardId)
    if (!existing) return null
    existing.state = 'expired_to_needs_you'
    existing.needs_you_item_id = needsYouItemId
    existing.updated_at_ms = this.host.nowMs()
    this.emitWizardUpdated(existing)
    return cloneWizard(existing)
  }

  /** Test/demo helper: open a child-task question bubble and emit `question_bubble_opened`. */
  openBubble(bubble: QuestionBubbleView): QuestionBubbleView {
    const taskKey = `${bubble.parent_session_id}::${bubble.child_task_id}`
    const prevMax = this.maxBubbleEpochByTask.get(taskKey) ?? 0
    if (bubble.bubble_epoch > prevMax) {
      this.maxBubbleEpochByTask.set(taskKey, bubble.bubble_epoch)
      for (const existing of this.bubbles.values()) {
        if (
          existing.parent_session_id === bubble.parent_session_id &&
          existing.child_task_id === bubble.child_task_id &&
          existing.bubble_epoch < bubble.bubble_epoch &&
          (existing.state ?? 'pending') === 'pending'
        ) {
          existing.state = 'superseded'
          existing.updated_at_ms = this.host.nowMs()
        }
      }
    }
    const stored = cloneBubble(bubble)
    this.bubbles.set(stored.bubble_id, stored)
    const seq = this.host.nextStreamSeq()
    this.host.emit(
      (t) => t.kind === 'session_timeline' && t.session_id === stored.parent_session_id,
      {
        channel: 'session_delta',
        delta: {
          kind: 'question_bubble_opened',
          session_id: stored.parent_session_id,
          bubble: cloneBubble(stored),
          seq,
        },
      },
    )
    return cloneBubble(stored)
  }

  private emitWizardUpdated(wizard: AskWizardView): void {
    const seq = this.host.nextStreamSeq()
    this.host.emit(
      (t) => t.kind === 'session_timeline' && t.session_id === wizard.session_id,
      {
        channel: 'session_delta',
        delta: {
          kind: 'question_wizard_updated',
          session_id: wizard.session_id,
          wizard_id: wizard.wizard_id,
          state: wizard.state ?? 'pending',
          needs_you_item_id: wizard.needs_you_item_id ?? null,
          seq,
        },
      },
    )
  }

  private emitBubbleResolved(bubble: QuestionBubbleView): void {
    const seq = this.host.nextStreamSeq()
    this.host.emit(
      (t) => t.kind === 'session_timeline' && t.session_id === bubble.parent_session_id,
      {
        channel: 'session_delta',
        delta: {
          kind: 'question_bubble_resolved',
          session_id: bubble.parent_session_id,
          bubble_id: bubble.bubble_id,
          child_task_id: bubble.child_task_id,
          bubble_epoch: bubble.bubble_epoch,
          state: bubble.state ?? 'dismissed',
          seq,
        },
      },
    )
  }

  async startMcpOAuth(args: McpOAuthStartArgs): Promise<McpOAuthStartOutcome> {
    if (this.nextOAuthError) {
      const err = this.nextOAuthError
      this.nextOAuthError = null
      throw new ProtocolErrorException(err)
    }
    const server = this.servers.get(args.serverId)
    if (!server) {
      throw protoErr('not_found', `External MCP server ${args.serverId} not found`)
    }
    if (server.transport_kind !== 'streamable_http') {
      throw protoErr('validation_failed', 'OAuth 2.1 is only supported for remote Streamable HTTP MCP servers.')
    }
    const ts = this.host.nowMs()
    const existingScopes =
      server.oauth_status?.kind === 'authorized' ? server.oauth_status.granted_scopes ?? [] : []
    const requiredScopes =
      server.oauth_status?.kind === 'step_up_required' ? server.oauth_status.required_scopes ?? [] : []
    const requested = args.extraScopes ?? []
    const scopeUnion = Array.from(
      new Set([...existingScopes, ...requiredScopes, ...requested].filter((s) => s.trim().length > 0)),
    )
    const grantedScopes = scopeUnion.length > 0 ? scopeUnion : ['mcp:tools']
    const nextEpoch = server.revocation_epoch ?? 0
    server.oauth_status = {
      kind: 'authorized',
      granted_scopes: grantedScopes,
      expires_at_ms: ts + 3_600_000,
      revocation_epoch: nextEpoch,
    }
    server.oauth_secret_ref = server.oauth_secret_ref ?? {
      scheme: 'keychain',
      redacted_label: `keychain:${server.server_id}-oauth`,
      credential_handle_id: `kc_${server.server_id}`,
    }
    server.updated_at_ms = ts
    return {
      server_id: server.server_id,
      authorize_url: `https://auth.example.invalid/oauth/authorize?client_id=hexagon-cimd&server=${encodeURIComponent(server.server_id)}`,
      redirect_uri: 'http://127.0.0.1:49152/callback',
      expires_at_ms: ts + 180_000,
    }
  }

  /**
   * Fail-closed pre-check for `update_group_task` when closing (`done` / `cancelled`).
   * Throws `conflict` carrying JSON-encoded `close_guard_reasons` unless a valid human `force_reason` is given.
   */
  checkGroupTaskCloseGuard(
    req: Extract<CommandRequest, { op: 'update_group_task' }>,
    ts: number,
  ): (() => void) | null {
    if (req.status !== 'done' && req.status !== 'cancelled') return null
    const blockers = this.taskCloseBlockers.get(req.task_id)
    if (!blockers || blockers.length === 0) return null
    const rawReason = req.force_reason ?? null
    if (rawReason == null || rawReason.trim().length === 0) {
      throw protoErr(
        'conflict',
        'Task cannot be closed while active blockers remain.',
        JSON.stringify({ close_guard_reasons: blockers }),
      )
    }
    const trimmed = rawReason.trim()
    if (new TextEncoder().encode(trimmed).length > MAX_GROUP_TASK_FORCE_REASON_BYTES) {
      throw protoErr('validation_failed', `Force-close reason exceeds ${MAX_GROUP_TASK_FORCE_REASON_BYTES} bytes.`)
    }
    if (containsPlaintextCredential(trimmed)) {
      throw protoErr('secret_redaction_blocked', 'Force-close reason must not contain secrets or tokens.')
    }
    return () => {
      this.taskCloseBlockers.delete(req.task_id)
      this.host.appendAuditComment?.(req.task_id, `[Force-closed by human] ${trimmed}`, ts)
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'list_external_mcp_servers': {
        const wsFilter = req.workspace_scope_id ?? null
        const servers = [...this.servers.values()]
          .filter((s) => !wsFilter || !s.workspace_scope_id || s.workspace_scope_id === wsFilter)
          .sort((a, b) => (b.updated_at_ms ?? 0) - (a.updated_at_ms ?? 0))
          .map(cloneServer)
        const workspace_approvals = [...this.mcpApprovals.values()]
          .filter((a) => !wsFilter || a.workspace_scope_id === wsFilter)
          .map((a) => ({ ...a, server_names: [...(a.server_names ?? [])] }))
        return { op: 'external_mcp_server_list', servers, workspace_approvals }
      }

      case 'list_user_hooks': {
        const wsFilter = req.workspace_scope_id ?? null
        const hooks = [...this.hooks.values()]
          .filter((h) => !wsFilter || h.scope.kind === 'user_global' || h.scope.workspace_scope_id === wsFilter)
          .map(cloneHook)
        const workspace_approvals = [...this.hookApprovals.values()]
          .filter((a) => !wsFilter || a.workspace_scope_id === wsFilter)
          .map((a) => ({ ...a, hook_ids: [...(a.hook_ids ?? [])] }))
        return { op: 'user_hook_list', hooks, workspace_approvals }
      }

      case 'get_ask_wizard': {
        const w = this.wizards.get(req.wizard_id) ?? null
        return { op: 'ask_wizard_detail', wizard: w ? cloneWizard(w) : null }
      }

      case 'list_ask_wizards': {
        const includeTerminal = Boolean(req.include_terminal)
        const list = [...this.wizards.values()]
          .filter((w) => {
            if (w.session_id !== req.session_id) return false
            const st: AskWizardState = w.state ?? 'pending'
            if (!includeTerminal && (st === 'submitted' || st === 'cancelled')) return false
            return true
          })
          .sort((a, b) => b.updated_at_ms - a.updated_at_ms)
          .map(cloneWizard)
        return { op: 'ask_wizard_list', session_id: req.session_id, wizards: list }
      }

      case 'list_question_bubbles': {
        const includeResolved = Boolean(req.include_resolved)
        const list = [...this.bubbles.values()]
          .filter((b) => {
            if (b.parent_session_id !== req.parent_session_id) return false
            if (!includeResolved && (b.state ?? 'pending') !== 'pending') return false
            return true
          })
          .sort((a, b) => b.updated_at_ms - a.updated_at_ms)
          .map(cloneBubble)
        return { op: 'question_bubble_list', parent_session_id: req.parent_session_id, bubbles: list }
      }

      default:
        return null
    }
  }

  handleCommand(req: CommandRequest, ts: number): CommandResponse | null {
    switch (req.op) {
      case 'upsert_external_mcp_server': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr('unauthorized', 'Forged host approval receipt rejected.')
        }
        const input = req.input
        const displayName = input.display_name.trim()
        if (!displayName || displayName.length > 128) {
          throw protoErr('validation_failed', 'External MCP server name is required (1..128 chars).')
        }
        if (input.transport_kind === 'streamable_http') {
          if (!isValidRemoteMcpHttpsUrl(input.endpoint_or_cmd.trim())) {
            throw protoErr(
              'validation_failed',
              'Remote MCP endpoint must be a clean HTTPS URL without query tokens or credentials.',
            )
          }
        } else {
          if (!input.endpoint_or_cmd.trim()) {
            throw protoErr('validation_failed', 'Stdio MCP server command must not be empty.')
          }
          if ((input.args?.length ?? 0) > MAX_HOOK_ARGS) {
            throw protoErr('validation_failed', `Too many arguments (max ${MAX_HOOK_ARGS}).`)
          }
        }
        if ((input.env_keys ?? []).some((k) => !k.trim() || k.includes('='))) {
          throw protoErr('validation_failed', 'Environment keys must be variable names only (no values).')
        }
        const id = input.server_id?.trim() || `ext-mcp-${makeUuidV7().slice(0, 8)}`
        const existing = this.servers.get(id)
        const saved: McpServerConfig = {
          server_id: id,
          display_name: displayName,
          transport_kind: input.transport_kind,
          endpoint_or_cmd: input.endpoint_or_cmd.trim(),
          args: input.transport_kind === 'stdio' ? [...(input.args ?? [])] : [],
          env_keys: [...(input.env_keys ?? [])],
          oauth_secret_ref: input.oauth_secret_ref ? { ...input.oauth_secret_ref } : null,
          protocol_era: input.transport_kind === 'streamable_http' ? (input.protocol_era ?? 'auto') : 'auto',
          oauth_status:
            input.transport_kind === 'stdio'
              ? { kind: 'not_required' }
              : existing?.transport_kind === 'streamable_http' && existing.oauth_status
                ? { ...existing.oauth_status }
                : { kind: 'not_required' },
          revocation_epoch: existing?.revocation_epoch ?? 0,
          workspace_scope_id: input.workspace_scope_id ?? null,
          enabled: Boolean(input.enabled),
          updated_at_ms: ts,
        }
        this.servers.set(id, saved)
        return { op: 'external_mcp_server_saved', server: cloneServer(saved) }
      }

      case 'delete_external_mcp_server': {
        if (!this.servers.delete(req.server_id)) {
          throw protoErr('not_found', `External MCP server ${req.server_id} not found`)
        }
        return { op: 'external_mcp_server_deleted', server_id: req.server_id }
      }

      case 'start_mcp_oauth': {
        throw protoErr('unauthorized', 'start_mcp_oauth must be initiated via hex_mcp_oauth_start')
      }

      case 'revoke_mcp_oauth': {
        const srv = this.servers.get(req.server_id)
        if (!srv) throw protoErr('not_found', `External MCP server ${req.server_id} not found`)
        if (srv.transport_kind !== 'streamable_http') {
          throw protoErr('validation_failed', 'Stdio MCP servers do not use OAuth 2.1.')
        }
        const nextEpoch = (srv.revocation_epoch ?? 0) + 1
        srv.revocation_epoch = nextEpoch
        srv.oauth_status = { kind: 'revoked', revocation_epoch: nextEpoch }
        srv.updated_at_ms = ts
        return { op: 'mcp_oauth_revoked', server_id: srv.server_id, revocation_epoch: nextEpoch }
      }

      case 'approve_workspace_mcp_config': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr('unauthorized', 'Forged host approval receipt rejected.')
        }
        if (req.rel_path !== '.mcp.json') {
          throw protoErr('validation_failed', 'Only root .mcp.json workspace manifests can be approved.')
        }
        if (!isValidSha256Hex(req.expected_sha256)) {
          throw protoErr('validation_failed', 'Invalid SHA-256 digest.')
        }
        const key = `${req.workspace_scope_id}::${req.rel_path}`
        const record = this.mcpApprovals.get(key)
        if (!record) throw protoErr('not_found', `Workspace MCP config ${req.rel_path} not found`)
        if (record.sha256 !== req.expected_sha256) {
          record.status = 'stale_digest'
          throw protoErr('conflict', 'File digest changed since last scan; review the updated digest.')
        }
        record.status = 'approved'
        record.approved_at_ms = ts
        record.approval_receipt_id = makeUuidV7()
        return {
          op: 'workspace_mcp_config_approved',
          approval: { ...record, server_names: [...(record.server_names ?? [])] },
        }
      }

      case 'upsert_user_hook': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr('unauthorized', 'Forged host approval receipt rejected.')
        }
        const spec = req.spec
        if (!spec.hook_id.trim()) throw protoErr('validation_failed', 'Hook ID is required.')
        if (spec.event === 'pre_tool_use' && spec.run_async) {
          throw protoErr('validation_failed', 'PreToolUse hooks must run synchronously (run_async=false).')
        }
        const timeoutMs = spec.timeout_ms ?? DEFAULT_HOOK_TIMEOUT_MS
        if (!Number.isInteger(timeoutMs) || timeoutMs < MIN_HOOK_TIMEOUT_MS || timeoutMs > MAX_HOOK_TIMEOUT_MS) {
          throw protoErr(
            'validation_failed',
            `Hook timeout must be between ${MIN_HOOK_TIMEOUT_MS} and ${MAX_HOOK_TIMEOUT_MS} ms.`,
          )
        }
        if (!spec.tool_matcher_glob.trim() || !spec.command.trim()) {
          throw protoErr('validation_failed', 'Tool matcher glob and command are required.')
        }
        if (spec.path_matcher_glob && spec.path_matcher_glob.includes('..')) {
          throw protoErr('validation_failed', 'Path matcher glob cannot contain parent traversal (..).')
        }
        if ((spec.args?.length ?? 0) > MAX_HOOK_ARGS) {
          throw protoErr('validation_failed', `Too many hook arguments (max ${MAX_HOOK_ARGS}).`)
        }
        const normalized: UserToolHookSpec = {
          ...cloneHook(spec),
          hook_id: spec.hook_id.trim(),
          tool_matcher_glob: spec.tool_matcher_glob.trim(),
          path_matcher_glob: spec.path_matcher_glob?.trim() || null,
          command: spec.command.trim(),
          timeout_ms: timeoutMs,
          run_async: spec.event === 'post_tool_use' ? Boolean(spec.run_async) : false,
          enabled: spec.enabled ?? true,
        }
        this.hooks.set(normalized.hook_id, normalized)
        return { op: 'user_hook_saved', spec: cloneHook(normalized) }
      }

      case 'delete_user_hook': {
        if (!this.hooks.delete(req.hook_id)) {
          throw protoErr('not_found', `User hook ${req.hook_id} not found`)
        }
        return { op: 'user_hook_deleted', hook_id: req.hook_id }
      }

      case 'approve_workspace_hook_config': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr('unauthorized', 'Forged host approval receipt rejected.')
        }
        if (!isValidSha256Hex(req.expected_sha256)) {
          throw protoErr('validation_failed', 'Invalid SHA-256 digest.')
        }
        const key = `${req.workspace_scope_id}::${req.rel_path}`
        const record = this.hookApprovals.get(key)
        if (!record) throw protoErr('not_found', `Workspace hook config ${req.rel_path} not found`)
        if (record.sha256 !== req.expected_sha256) {
          record.status = 'stale_digest'
          throw protoErr('conflict', 'Hook config digest changed since last scan.')
        }
        record.status = 'approved'
        record.approved_at_ms = ts
        record.approval_receipt_id = makeUuidV7()
        return {
          op: 'workspace_hook_config_approved',
          approval: { ...record, hook_ids: [...(record.hook_ids ?? [])] },
        }
      }

      case 'synthesize_user_hook_draft': {
        const prompt = req.prompt.trim()
        if (!prompt) throw protoErr('validation_failed', 'Hook synthesis prompt must not be empty.')
        const isPost = /after|post|log|notify|format/i.test(prompt)
        const draft: UserToolHookSpec = {
          hook_id: `hook-${makeUuidV7().slice(0, 8)}`,
          scope: req.workspace_scope_id
            ? { kind: 'workspace', workspace_scope_id: req.workspace_scope_id }
            : { kind: 'user_global' },
          event: isPost ? 'post_tool_use' : 'pre_tool_use',
          tool_matcher_glob: /bash|shell|exec/i.test(prompt) ? 'bash*' : '*',
          path_matcher_glob: null,
          command: '/usr/local/bin/hex-hook-check',
          args: ['--check'],
          timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
          on_failure: isPost ? 'fail_open' : 'fail_closed',
          run_async: isPost,
          enabled: true,
          expected_digest: null,
          description: prompt.slice(0, 120),
        }
        return {
          op: 'user_hook_draft_synthesized',
          result: {
            draft,
            rationale: 'Generated a scoped hook draft honoring fail-closed defaults for pre-tool checks.',
            warnings: ['Review the command path and arguments before enabling.'],
          },
        }
      }

      case 'save_ask_wizard_draft': {
        const wizard = this.wizards.get(req.wizard_id)
        if (!wizard) throw protoErr('not_found', `Ask wizard ${req.wizard_id} not found`)
        const curState = wizard.state ?? 'pending'
        if (curState === 'submitted' || curState === 'cancelled' || curState === 'expired_to_needs_you') {
          throw protoErr('conflict', `Wizard ${req.wizard_id} is already ${curState}.`)
        }
        if (req.answers.length > MAX_ASK_WIZARD_QUESTIONS) {
          throw protoErr('validation_failed', `Too many wizard answers (max ${MAX_ASK_WIZARD_QUESTIONS}).`)
        }
        const merged = new Map<string, AskWizardDraftAnswer>()
        for (const a of wizard.draft_answers ?? []) merged.set(a.question_id, { ...a })
        for (const a of req.answers) {
          merged.set(a.question_id, {
            question_id: a.question_id,
            selected_option_ids: [...(a.selected_option_ids ?? [])],
            custom_text: a.custom_text ?? null,
          })
        }
        wizard.draft_answers = [...merged.values()]
        if (curState === 'pending') wizard.state = 'drafted'
        wizard.updated_at_ms = ts
        this.emitWizardUpdated(wizard)
        return { op: 'ask_wizard_updated', wizard: cloneWizard(wizard) }
      }

      case 'submit_ask_wizard': {
        const wizard = this.wizards.get(req.wizard_id)
        if (!wizard) throw protoErr('not_found', `Ask wizard ${req.wizard_id} not found`)
        const curState = wizard.state ?? 'pending'
        if (curState === 'submitted' || curState === 'cancelled') {
          throw protoErr('conflict', `Cannot submit wizard in state ${curState}.`)
        }
        wizard.draft_answers = req.answers.map((a) => ({
          question_id: a.question_id,
          selected_option_ids: [...(a.selected_option_ids ?? [])],
          custom_text: a.custom_text ?? null,
        }))
        wizard.state = 'submitted'
        wizard.updated_at_ms = ts
        this.emitWizardUpdated(wizard)
        return { op: 'ask_wizard_updated', wizard: cloneWizard(wizard) }
      }

      case 'cancel_ask_wizard': {
        const wizard = this.wizards.get(req.wizard_id)
        if (!wizard) throw protoErr('not_found', `Ask wizard ${req.wizard_id} not found`)
        if (wizard.state === 'submitted') {
          throw protoErr('conflict', 'Wizard was already submitted.')
        }
        wizard.state = 'cancelled'
        wizard.updated_at_ms = ts
        this.emitWizardUpdated(wizard)
        return { op: 'ask_wizard_updated', wizard: cloneWizard(wizard) }
      }

      case 'answer_question_bubble': {
        const bubble = this.bubbles.get(req.bubble_id)
        if (!bubble) throw protoErr('not_found', `Question bubble ${req.bubble_id} not found`)
        const taskKey = `${bubble.parent_session_id}::${bubble.child_task_id}`
        const maxEpoch = this.maxBubbleEpochByTask.get(taskKey) ?? bubble.bubble_epoch
        if (req.bubble_epoch !== bubble.bubble_epoch || req.bubble_epoch < maxEpoch) {
          throw protoErr('conflict', 'Question bubble epoch is stale and was superseded.')
        }
        if ((bubble.state ?? 'pending') !== 'pending') {
          throw protoErr('conflict', `Question bubble is already ${bubble.state}.`)
        }
        const answer = req.answer_text.trim()
        if (!answer) throw protoErr('validation_failed', 'Answer text must not be empty.')
        bubble.answer_text = answer
        if (req.evidence_refs && req.evidence_refs.length > 0) {
          bubble.evidence_refs = req.evidence_refs.map((r) => ({ ...r }))
        }
        bubble.state = 'answered_by_human'
        bubble.updated_at_ms = ts
        this.maxBubbleEpochByTask.set(taskKey, Math.max(maxEpoch, bubble.bubble_epoch))
        this.emitBubbleResolved(bubble)
        return { op: 'question_bubble_updated', bubble: cloneBubble(bubble) }
      }

      case 'dismiss_question_bubble': {
        const bubble = this.bubbles.get(req.bubble_id)
        if (!bubble) throw protoErr('not_found', `Question bubble ${req.bubble_id} not found`)
        const taskKey = `${bubble.parent_session_id}::${bubble.child_task_id}`
        const maxEpoch = this.maxBubbleEpochByTask.get(taskKey) ?? bubble.bubble_epoch
        if (req.bubble_epoch !== bubble.bubble_epoch || req.bubble_epoch < maxEpoch) {
          throw protoErr('conflict', 'Question bubble epoch is stale and was superseded.')
        }
        bubble.state = 'dismissed'
        bubble.updated_at_ms = ts
        this.maxBubbleEpochByTask.set(taskKey, Math.max(maxEpoch, bubble.bubble_epoch))
        this.emitBubbleResolved(bubble)
        return { op: 'question_bubble_updated', bubble: cloneBubble(bubble) }
      }

      default:
        return null
    }
  }
}
