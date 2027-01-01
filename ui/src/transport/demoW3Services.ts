// Extracted Wave 3 Services, Projects, Connectors, Updates & Workspace Files DemoTransport handlers (D40 anti-bloat).
import type {
  AgentBackendStatus,
  BackendUpdateInfo,
  BackendUpdatePlan,
  Bot,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  ConnectorAuthPlan,
  ConnectorView,
  KeepAwakeState,
  LookAroundSuggestion,
  NeedsYouEntry,
  PreparedServiceDraft,
  ProjectEntry,
  ProviderPresetView,
  QueryRequest,
  QueryResponse,
  QuotaWindow,
  ResolvedModelSelection,
  SafeU64,
  ServiceDraftInput,
  ServiceView,
  SessionId,
  StreamPayload,
  StreamTopic,
  TurnDiffSnapshot,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException } from './client'
import { DEMO_GITHUB_AVATAR_HASH, makeDemoModelDescriptors, makeDemoTurnDiff } from './demoW3Seed'
import {
  demoListWorkspaceFiles,
  demoReadWorkspaceFile,
  demoWriteWorkspaceFile,
  type DemoWorkspaceFileRecord,
} from './demoW3Shell'

export interface DemoW3ServicesContext {
  providerPresets: ProviderPresetView[]
  services: ServiceView[]
  preparedServiceDrafts: Map<string, { draft: ServiceDraftInput; prepared: PreparedServiceDraft }>
  backends: AgentBackendStatus[]
  bots: Bot[]
  sessions: Map<SessionId, CanonicalSessionSnapshot>
  modelSelections: Map<string, ResolvedModelSelection>
  quotaWindows: QuotaWindow[]
  getKeepAwakeState: () => KeepAwakeState
  setKeepAwakeState: (next: KeepAwakeState) => void
  backendUpdates: BackendUpdateInfo[]
  backendUpdatePlans: Map<string, BackendUpdatePlan>
  projects: ProjectEntry[]
  connectors: ConnectorView[]
  connectorPlans: Map<string, ConnectorAuthPlan>
  lookAroundSuggestions: LookAroundSuggestion[]
  needsYouEntries: NeedsYouEntry[]
  turnDiffs: Map<SessionId, TurnDiffSnapshot>
  workspaceFiles: DemoWorkspaceFileRecord[]
  nextId: (prefix: string) => string
  nowMs: () => number
  requireSession: (id: SessionId) => CanonicalSessionSnapshot
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
  executeConfirmBackendUpdate: (planId: string, expectedPin: string) => CommandResponse
}

function fail(code: 'not_found' | 'validation_failed' | 'conflict', message: string): never {
  throw new ProtocolErrorException({ code, message, retryable: false, recovery_action: { kind: 'none' } })
}

/** Mirrors daemon `w3_bots::unbind` cascade for DemoTransport services state. */
export function cascadeDemoWorkspaceUnbind(
  ctx: Pick<DemoW3ServicesContext, 'projects' | 'bots' | 'lookAroundSuggestions'>,
  workspaceScopeId: string,
): void {
  for (let i = ctx.projects.length - 1; i >= 0; i -= 1) {
    const ws = ctx.projects[i].workspace
    if (ws.kind !== 'unbound' && ws.scope_id === workspaceScopeId) {
      ctx.projects.splice(i, 1)
    }
  }
  for (const bot of ctx.bots) {
    if (bot.default_workspace_id === workspaceScopeId) {
      bot.default_workspace_id = null
    }
  }
  for (let i = ctx.lookAroundSuggestions.length - 1; i >= 0; i -= 1) {
    if (ctx.lookAroundSuggestions[i].workspace_scope_id === workspaceScopeId) {
      ctx.lookAroundSuggestions.splice(i, 1)
    }
  }
}

export function handleDemoW3ServiceQuery(ctx: DemoW3ServicesContext, req: QueryRequest): QueryResponse | null {
  switch (req.op) {
    case 'list_provider_presets':
      return {
        op: 'provider_preset_list',
        revision: 1,
        presets: ctx.providerPresets.map((p) => ({ ...p, example_models: [...p.example_models] })),
      }

    case 'list_services':
      return { op: 'service_list', services: ctx.services.map((s) => ({ ...s })) }

    case 'get_service': {
      const svc = ctx.services.find((s) => s.id === req.service_id)
      if (!svc) fail('not_found', `Service ${req.service_id} not found`)
      return { op: 'service_detail', service: { ...svc } }
    }

    case 'fetch_service_models': {
      const svc = ctx.services.find((s) => s.id === req.service_or_draft_id)
      const preset = ctx.providerPresets.find((p) => p.id === svc?.preset_id)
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
      const activeSelection = ctx.modelSelections.get(key) ?? null
      const backendOptions = ctx.backends.map((b) => ({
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
        windows: ctx.quotaWindows
          .filter((w) => !req.backend_id || w.backend_id === req.backend_id)
          .map((w) => ({ ...w })),
        observed_at_ms: ctx.nowMs(),
      }

    case 'get_keep_awake':
      return { op: 'keep_awake', state: { ...ctx.getKeepAwakeState() } }

    case 'check_backend_update':
      return {
        op: 'backend_update_list',
        updates: ctx.backendUpdates
          .filter((u) => !req.backend_id || u.backend_id === req.backend_id)
          .map((u) => ({ ...u, release_summary_lines: [...u.release_summary_lines] })),
      }

    case 'list_projects':
      return {
        op: 'project_list',
        projects: ctx.projects.filter((p) => req.include_archived || !p.archived).map((p) => ({ ...p })),
      }

    case 'list_connectors':
      return { op: 'connector_list', connectors: ctx.connectors.map((c) => ({ ...c, scopes: [...c.scopes] })) }

    case 'read_avatar':
      if (
        req.avatar_hash === DEMO_GITHUB_AVATAR_HASH &&
        !ctx.connectors.some((c) => c.avatar_hash === req.avatar_hash)
      ) {
        fail('not_found', `Avatar ${req.avatar_hash} not found`)
      }
      return null

    case 'list_look_around_suggestions':
      return {
        op: 'look_around_suggestion_list',
        suggestions: ctx.lookAroundSuggestions
          .filter((s) => (!req.bot_id || s.bot_id === req.bot_id) && (req.include_resolved || s.status === 'pending'))
          .map((s) => ({ ...s })),
      }

    case 'list_needs_you':
      return {
        op: 'needs_you_list',
        entries: ctx.needsYouEntries
          .filter((e) => !req.workspace_scope_id || e.workspace_scope_id === req.workspace_scope_id)
          .map((e) => ({ ...e })),
      }

    case 'get_turn_diff': {
      const diff = ctx.turnDiffs.get(req.session_id) ?? makeDemoTurnDiff(req.session_id, ctx.nowMs())
      ctx.turnDiffs.set(req.session_id, diff)
      return { op: 'turn_diff', diff: { ...diff } }
    }

    case 'list_workspace_files':
      return demoListWorkspaceFiles(ctx.workspaceFiles, req.scope_id, req.rel_dir, req.max_entries)

    case 'read_workspace_file':
      return demoReadWorkspaceFile(ctx.workspaceFiles, req.rel_path, req.max_bytes)

    default:
      return null
  }
}

export function handleDemoW3ServiceCommand(
  ctx: DemoW3ServicesContext,
  req: CommandRequest,
  ts: number,
): CommandResponse | null {
  switch (req.op) {
    case 'prepare_service': {
      const draftId = ctx.nextId('svc-draft')
      const prepared: PreparedServiceDraft = {
        draft_id: draftId,
        endpoint_preview: req.draft.base_url.trim(),
        protocol: req.draft.protocol,
        requires_credential_enrollment: !req.draft.local_no_key,
        expires_at_ms: ts + 300_000,
      }
      ctx.preparedServiceDrafts.set(draftId, { draft: req.draft, prepared })
      return { op: 'service_prepared', prepared }
    }

    case 'begin_credential_enrollment': {
      const entry = ctx.preparedServiceDrafts.get(req.draft_id)
      if (!entry) fail('not_found', `Prepared service draft ${req.draft_id} not found`)
      return {
        op: 'credential_enrollment_started',
        challenge: {
          credential_receipt_id: ctx.nextId('cred-receipt'),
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
      const entry = ctx.preparedServiceDrafts.get(req.draft_id)
      if (!entry) fail('not_found', `Prepared service draft ${req.draft_id} not found`)
      const preset = ctx.providerPresets.find((p) => p.id === entry.draft.preset_id)
      const svc: ServiceView = {
        id: ctx.nextId('svc'),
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
      ctx.services.push(svc)
      ctx.preparedServiceDrafts.delete(req.draft_id)
      ctx.emit((t) => t.kind === 'service_events', {
        channel: 'service_changed',
        event: { kind: 'created', service_id: svc.id, rev: svc.rev, service: svc, timestamp_ms: ts },
      })
      return { op: 'service_saved', service: { ...svc } }
    }

    case 'update_service': {
      const idx = ctx.services.findIndex((s) => s.id === req.service_id)
      const entry = ctx.preparedServiceDrafts.get(req.draft_id)
      if (idx < 0 || !entry) fail('not_found', `Service ${req.service_id} or draft ${req.draft_id} not found`)
      const prev = ctx.services[idx]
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
      ctx.services[idx] = next
      ctx.preparedServiceDrafts.delete(req.draft_id)
      return { op: 'service_saved', service: { ...next } }
    }

    case 'set_service_enabled': {
      const idx = ctx.services.findIndex((s) => s.id === req.service_id)
      if (idx < 0) fail('not_found', `Service ${req.service_id} not found`)
      const next = { ...ctx.services[idx], rev: ctx.services[idx].rev + 1, enabled: req.enabled }
      ctx.services[idx] = next
      return { op: 'service_saved', service: { ...next } }
    }

    case 'delete_service': {
      const idx = ctx.services.findIndex((s) => s.id === req.service_id)
      if (idx >= 0) ctx.services.splice(idx, 1)
      return { op: 'service_deleted', service_id: req.service_id }
    }

    case 'test_service': {
      const svc = ctx.services.find((s) => s.id === req.service_or_draft_id)
      const isMinimal = req.mode === 'minimal_generation'
      if (isMinimal && !req.model_id?.trim()) fail('validation_failed', 'MinimalGeneration test requires a non-empty model_id')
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
      for (const s of ctx.services) s.is_background_utility = Boolean(req.service_id && s.id === req.service_id)
      return { op: 'background_utility_route_updated', service_id: req.service_id ?? null, model_id: req.model_id ?? null }
    }

    case 'select_turn_model': {
      const key = `${req.session_id}:${req.bot_id}`
      const prev = ctx.modelSelections.get(key)
      const resolution: ResolvedModelSelection = {
        session_id: req.session_id,
        bot_id: req.bot_id,
        rev: (prev?.rev ?? req.expected_rev) + 1,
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
      ctx.modelSelections.set(key, resolution)
      return { op: 'turn_model_selected', resolution, handoff: null }
    }

    case 'set_keep_awake_mode': {
      const next: KeepAwakeState = {
        ...ctx.getKeepAwakeState(),
        mode: req.mode,
        active_assertion: req.mode === 'always_on',
        expires_at_ms: req.ttl_ms ? ts + req.ttl_ms : null,
      }
      ctx.setKeepAwakeState(next)
      ctx.emit((t) => t.kind === 'keep_awake', { channel: 'keep_awake_changed', state: { ...next } })
      return { op: 'keep_awake_updated', state: { ...next } }
    }

    case 'prepare_backend_update': {
      const info = ctx.backendUpdates.find((u) => u.backend_id === req.backend_id)
      const planId = ctx.nextId('upd-plan')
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
      ctx.backendUpdatePlans.set(planId, plan)
      return { op: 'backend_update_prepared', plan }
    }

    case 'confirm_backend_update':
      return ctx.executeConfirmBackendUpdate(req.plan_id, req.expected_pin)

    case 'add_project': {
      if (req.workspace.kind === 'unbound') fail('validation_failed', 'Project workspace must be bound')
      const proj: ProjectEntry = {
        project_id: ctx.nextId('proj'),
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
      ctx.projects.unshift(proj)
      return { op: 'project_added', project: { ...proj } }
    }

    case 'update_project': {
      const idx = ctx.projects.findIndex((p) => p.project_id === req.project_id)
      if (idx < 0) fail('not_found', `Project ${req.project_id} not found`)
      const prev = ctx.projects[idx]
      if (req.expected_rev !== prev.rev) {
        fail('conflict', `Project ${req.project_id} revision conflict`)
      }
      const next: ProjectEntry = {
        ...prev,
        display_name: req.display_name ?? prev.display_name,
        default_bot_id: req.default_bot_id !== undefined ? req.default_bot_id : prev.default_bot_id,
        rules_markdown: req.rules_markdown ?? prev.rules_markdown,
        pinned: req.pinned ?? prev.pinned,
        archived: req.archived ?? prev.archived,
        rev: prev.rev + 1,
        updated_at_ms: ts,
      }
      ctx.projects[idx] = next
      return { op: 'project_updated', project: { ...next } }
    }

    case 'remove_project': {
      const idx = ctx.projects.findIndex((p) => p.project_id === req.project_id)
      if (idx < 0) fail('not_found', `Project ${req.project_id} not found`)
      if (req.expected_rev !== ctx.projects[idx].rev) {
        fail('conflict', `Project ${req.project_id} revision conflict`)
      }
      ctx.projects.splice(idx, 1)
      return { op: 'project_removed', project_id: req.project_id }
    }

    case 'prepare_connector_auth': {
      const existing = req.connector_id
        ? ctx.connectors.find((c) => c.id === req.connector_id)
        : ctx.connectors.find((c) => c.kind === req.kind)
      const plan: ConnectorAuthPlan = {
        connector_id: existing?.id ?? ctx.nextId('conn'),
        kind: req.kind,
        challenge_id: ctx.nextId('chal'),
        requested_scopes: req.requested_scopes,
        auth_url_hint: `https://oauth.hexagon.local/${req.kind}`,
        uses_local_delegate: req.kind === 'github',
        expires_at_ms: ts + 300_000,
      }
      ctx.connectorPlans.set(plan.challenge_id, plan)
      return { op: 'connector_auth_prepared', plan }
    }

    case 'complete_connector_auth': {
      const plan = ctx.connectorPlans.get(req.challenge_id)
      let conn = ctx.connectors.find((c) => c.id === req.connector_id)
      const isGithub = (conn?.kind ?? plan?.kind) === 'github'
      if (!conn) {
        conn = {
          id: req.connector_id,
          kind: plan?.kind ?? 'custom_mcp',
          display_name: plan?.kind ?? 'Connector',
          status: 'connected',
          account_display: isGithub ? '@hexagon-dev' : '@demo-user',
          avatar_hash: isGithub ? DEMO_GITHUB_AVATAR_HASH : null,
          scopes: plan?.requested_scopes ?? [],
          brand_key: plan?.kind ?? 'mcp',
          rev: 1,
        }
        ctx.connectors.push(conn)
      } else {
        conn.status = 'connected'
        conn.account_display = conn.account_display ?? (isGithub ? '@hexagon-dev' : '@demo-user')
        conn.avatar_hash = isGithub ? DEMO_GITHUB_AVATAR_HASH : null
        conn.rev += 1
      }
      ctx.connectorPlans.delete(req.challenge_id)
      return { op: 'connector_auth_completed', connector: { ...conn } }
    }

    case 'disconnect_connector': {
      const conn = ctx.connectors.find((c) => c.id === req.connector_id)
      if (conn) {
        conn.status = 'disconnected'
        conn.account_display = null
        conn.avatar_hash = null
        conn.rev += 1
      }
      return { op: 'connector_disconnected', connector_id: req.connector_id }
    }

    case 'update_look_around_config': {
      const bot = ctx.bots.find((b) => b.bot_id === req.bot_id)
      if (bot) bot.look_around = { ...req.config }
      return { op: 'look_around_config_updated', bot_id: req.bot_id, config: { ...req.config } }
    }

    case 'trigger_look_around': {
      const bot = ctx.bots.find((b) => b.bot_id === req.bot_id)
      if (bot?.look_around) bot.look_around = { ...bot.look_around, last_run_at_ms: ts }
      return { op: 'look_around_triggered', bot_id: req.bot_id, run_ref_id: ctx.nextId('patrol'), started_at_ms: ts }
    }

    case 'dispatch_look_around_suggestion': {
      const sugg = ctx.lookAroundSuggestions.find((s) => s.suggestion_id === req.suggestion_id)
      if (sugg) sugg.status = 'dispatched'
      const targetSessionId = req.target_session_id ?? ctx.sessions.keys().next().value ?? ctx.nextId('sess')
      return { op: 'look_around_suggestion_dispatched', suggestion_id: req.suggestion_id, session_id: targetSessionId, turn_id: null }
    }

    case 'resolve_needs_you': {
      const idx = ctx.needsYouEntries.findIndex((e) => e.item_id === req.item_id)
      if (idx < 0) fail('not_found', `NeedsYou entry ${req.item_id} not found`)
      if (ctx.needsYouEntries[idx].detail.kind === 'tool_approval') {
        fail('validation_failed', 'ToolApproval entries must be resolved via ResolveToolApproval, not ResolveNeedsYou')
      }
      const [removed] = ctx.needsYouEntries.splice(idx, 1)
      if (removed.detail.kind === 'look_around_suggestion') {
        const targetId = removed.detail.suggestion.suggestion_id
        const sugg = ctx.lookAroundSuggestions.find((s) => s.suggestion_id === targetId)
        if (sugg) sugg.status = req.decision.kind === 'dismiss' || req.decision.kind === 'deny' ? 'dismissed' : 'dispatched'
      }
      return {
        op: 'needs_you_resolved',
        receipt: { item_id: req.item_id, host_approval_receipt_id: req.host_approval_receipt_id ?? null, resolved_at_ms: ts },
      }
    }

    case 'review_proposed_plan': {
      const snap = ctx.requireSession(req.session_id)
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

    case 'revert_turn_checkpoint':
      ctx.turnDiffs.delete(req.session_id)
      return { op: 'turn_checkpoint_reverted', session_id: req.session_id, turn_id: req.turn_id, reverted_files: ['src/transport/client.ts'], reverted_at_ms: ts }

    case 'compact_session_context': {
      const snap = ctx.requireSession(req.session_id)
      const before = snap.context_usage ?? {
        used_tokens: 92_000,
        window_tokens: 200_000,
        auto_compact_threshold_pct: 80,
        breakdown: { system_rules: 8_000, mcp_schemas: 12_000, memory: 6_000, conversation: 58_000, output_reserve: 8_000 },
      }
      const after = {
        ...before,
        used_tokens: Math.max(8_000, Math.round(before.used_tokens * 0.35)),
        breakdown: before.breakdown
          ? { ...before.breakdown, conversation: Math.max(2_000, Math.round(before.breakdown.conversation * 0.25)) }
          : null,
      }
      snap.context_usage = after
      return { op: 'session_context_compacted', session_id: req.session_id, before, after, compacted_at_ms: ts }
    }

    case 'write_workspace_file':
      return demoWriteWorkspaceFile(ctx.workspaceFiles, req.rel_path, req.content_utf8, req.expected_sha256)

    default:
      return null
  }
}
