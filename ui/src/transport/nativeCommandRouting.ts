// Pure, unit-testable Wave 3.2A / D41 privileged command routing & wire normalization (frozen R5 contract).
import {
  DEFAULT_MAX_TOOL_STEPS_PER_TURN,
  isSafeU64,
  MAX_TOOL_STEPS_PER_TURN,
  MIN_TOOL_STEPS_PER_TURN,
  type AppSettings,
  type AppSettingsPatch,
  type AutonomyTier,
  type CommandRequest,
  type ConfigImportMode,
  type EcosystemImportItem,
  type McpServerDraftInput,
  type SafeU64,
  type ServiceTestMode,
  type SessionPermissionMode,
  type ToolApprovalResolution,
  type UserToolHookSpec,
} from '@hexagon/protocol-ts'
import { filterOutboundInlineAttachments } from '@/lib/attachments'
import { ProtocolErrorException, type HexClient } from './client'

/**
 * Fail-closed native command dispatcher helper (B4).
 * Returns `client.nativeCommand` bound to `client`, or throws an authoritative `ProtocolErrorException`
 * (`code: 'unauthorized'`, `retryable: false`) so callers NEVER fall back to `client.command`.
 */
export function requireNativeCommand(
  client: Pick<HexClient, 'nativeCommand'>,
  opName: string,
): NonNullable<HexClient['nativeCommand']> {
  if (!client.nativeCommand) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `Native command channel unavailable for ${opName}`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  return client.nativeCommand.bind(client)
}

/** Fail-closed prohibited direct command ops on BOTH `hex_command` AND `hex_native_command`. */
export const PROHIBITED_DIRECT_OPS = new Set<CommandRequest['op']>([
  'bind_workspace_path',
  'execute_approved_scm_hook',
  'resolve_recovery_checkpoint',
  'confirm_backend_update',
  'start_mcp_oauth',
])

/** Commands permitted on `hex_native_command` (preserving 233 + Wave 3.2A/D41/§七 + V38 P1-1 + P1-B privileged ops). */
export const NATIVE_ALLOWED_OPS = new Set<CommandRequest['op']>([
  'begin_credential_enrollment',
  'complete_connector_auth',
  'resolve_needs_you',
  'resolve_tool_approval',
  'add_mcp_server',
  'upsert_external_mcp_server',
  'approve_workspace_mcp_config',
  'approve_workspace_hook_config',
  'upsert_user_hook',
  'update_group_task',
  'create_skill',
  'set_session_permission_mode',
  'update_app_settings',
  'test_service',
  'prepare_app_update_restart',
  'apply_config_backup_import',
  'apply_ecosystem_import',
  'discard_git_working_paths',
  'run_git_stash_op',
  'run_git_sync_op',
  'create_git_commit',
])

/** Commands that MUST ALWAYS use `hex_native_command` and NEVER `hex_command`. */
export const ALWAYS_NATIVE_OPS = new Set<CommandRequest['op']>([
  'begin_credential_enrollment',
  'add_mcp_server',
  'approve_workspace_mcp_config',
  'approve_workspace_hook_config',
  'create_skill',
  'prepare_app_update_restart',
  'discard_git_working_paths',
])

const PERMISSION_MODE_RANK: Record<SessionPermissionMode, number> = {
  read_only_plan: 0,
  controlled_approval: 1,
  workspace_auto: 2,
  full_autonomy: 3,
}

const AUTONOMY_TIER_RANK: Record<AutonomyTier, number> = {
  l0: 0,
  l1: 1,
  l2: 2,
  l3: 3,
}

export function permissionModeRank(mode: SessionPermissionMode): number {
  return PERMISSION_MODE_RANK[mode]
}

export function autonomyTierRank(tier: AutonomyTier): number {
  return AUTONOMY_TIER_RANK[tier]
}

/**
 * Wave P1-B / D61 (`UpsertExternalMcpServer`, aligned with `hex-desktop/src/approval/review.rs` & `bridge/validation.rs`):
 * Route via `hex_native_command` IF AND ONLY IF enabling a local Stdio MCP server
 * (`transport_kind === 'stdio' && enabled === true`).
 * Remote HTTP (`streamable_http`) and disabled (`enabled !== true`) saves MUST use `hex_command`.
 */
export function shouldRouteUpsertExternalMcpNative(
  input: Pick<McpServerDraftInput, 'transport_kind' | 'enabled'>,
): boolean {
  return input.transport_kind === 'stdio' && input.enabled === true
}

/**
 * Wave P1-B (`UpsertUserHook`):
 * Route via `hex_native_command` IF AND ONLY IF saving an enabled executable hook (`spec.enabled === true`).
 * Disabled hook saves (`spec.enabled !== true`) MUST use `hex_command`.
 */
export function shouldRouteUpsertUserHookNative(
  spec: Pick<UserToolHookSpec, 'enabled'>,
): boolean {
  return spec.enabled === true
}

/**
 * Wave P1-B (`UpdateGroupTask` force-close):
 * Route via `hex_native_command` IF AND ONLY IF supplying a non-empty human `force_reason`.
 * Normal task updates without `force_reason` MUST stay on `hex_command`.
 */
export function shouldRouteUpdateGroupTaskNative(
  req: Pick<Extract<CommandRequest, { op: 'update_group_task' }>, 'force_reason'>,
): boolean {
  return typeof req.force_reason === 'string' && req.force_reason.trim().length > 0
}

/**
 * §七 Orthogonal Dual-Channel Routing (`TestService`):
 * - `minimal_generation` (paid 1-token verification) -> `hex_native_command`
 * - `catalog` (read-only catalog probe) -> `hex_command`
 */
export function shouldRouteTestServiceNative(mode: ServiceTestMode): boolean {
  return mode === 'minimal_generation'
}

/**
 * Frozen R5 Rule 1 (`ResolveToolApproval`):
 * - `approved_session` -> ALWAYS `hex_native_command`
 * - `approved_once` -> `hex_native_command` when EITHER entry OR detail `requires_host_approval_receipt === true`
 * - `rejected` -> `hex_command`
 */
export function shouldRouteToolApprovalNative(
  resolution: ToolApprovalResolution,
  entryRequiresHostReceipt: boolean,
  detailRequiresHostReceipt = false,
): boolean {
  if (resolution === 'approved_session') return true
  if (resolution === 'approved_once') {
    return Boolean(entryRequiresHostReceipt || detailRequiresHostReceipt)
  }
  return false
}

/**
 * Frozen R5 Rule 4 (`SetSessionPermissionMode`):
 * Route to `hex_native_command` ONLY when escalating mode (`target > current`) to `workspace_auto` or `full_autonomy`.
 */
export function shouldRoutePermissionModeNative(
  currentMode: SessionPermissionMode,
  targetMode: SessionPermissionMode,
): boolean {
  return (
    permissionModeRank(targetMode) > permissionModeRank(currentMode) &&
    (targetMode === 'workspace_auto' || targetMode === 'full_autonomy')
  )
}

/**
 * Frozen R5 Rule 5 (`UpdateAppSettings`):
 * Route to `hex_native_command` whenever ANY applies relative to current authoritative settings:
 * - elevating `default_autonomy_tier` to `>= l2`
 * - disabling `require_hook_sha256_verification` or `anti_poisoning_guard_enabled`
 * - raising OR removing daily/monthly `spend_guardrails` hard caps
 * - raising `max_tool_steps_per_turn`
 * - disabling `group_loop_breaker_enabled`
 * - explicit `launch_at_login` field present (`true` OR `false`)
 */
export function shouldRouteAppSettingsNative(
  current: AppSettings | null | undefined,
  patch: AppSettingsPatch,
): boolean {
  if (patch.launch_at_login !== undefined && patch.launch_at_login !== null) {
    return true
  }

  // B4 fail-closed: when authoritative current settings have not loaded yet (`current == null`),
  // treat any >= L2 tier or spend_guardrails mutation as privileged.
  if (current == null) {
    if (patch.default_autonomy_tier != null && autonomyTierRank(patch.default_autonomy_tier) >= 2) {
      return true
    }
    if (patch.spend_guardrails != null) {
      return true
    }
  }

  const curTier: AutonomyTier = current?.default_autonomy_tier ?? 'l1'
  if (
    patch.default_autonomy_tier != null &&
    autonomyTierRank(patch.default_autonomy_tier) >= 2 &&
    autonomyTierRank(patch.default_autonomy_tier) > autonomyTierRank(curTier)
  ) {
    return true
  }

  if ((current?.require_hook_sha256_verification ?? true) && patch.require_hook_sha256_verification === false) {
    return true
  }
  if ((current?.anti_poisoning_guard_enabled ?? true) && patch.anti_poisoning_guard_enabled === false) {
    return true
  }

  if (patch.spend_guardrails != null) {
    const curGuard = current?.spend_guardrails
    const nextGuard = patch.spend_guardrails

    const curDailyCap = curGuard?.daily_hard_cap_micro_usd ?? null
    const nextDailyCap = nextGuard.daily_hard_cap_micro_usd ?? null
    if (curDailyCap !== null && (nextDailyCap === null || nextDailyCap > curDailyCap)) {
      return true
    }

    const curMonthlyCap = curGuard?.monthly_hard_cap_micro_usd ?? null
    const nextMonthlyCap = nextGuard.monthly_hard_cap_micro_usd ?? null
    if (curMonthlyCap !== null && (nextMonthlyCap === null || nextMonthlyCap > curMonthlyCap)) {
      return true
    }

    const curSteps = curGuard?.max_tool_steps_per_turn ?? DEFAULT_MAX_TOOL_STEPS_PER_TURN
    const nextSteps = nextGuard.max_tool_steps_per_turn ?? DEFAULT_MAX_TOOL_STEPS_PER_TURN
    if (nextSteps > curSteps) {
      return true
    }

    if ((curGuard?.group_loop_breaker_enabled ?? true) && nextGuard.group_loop_breaker_enabled === false) {
      return true
    }
  }

  return false
}

/**
 * Wave 3.4A fail-closed routing (`ApplyConfigBackupImport`):
 * Route via `hex_native_command` whenever `mode === 'replace_settings'` OR `requiresHostApproval !== false`
 * (fail-closed if preview has not confirmed `requires_host_approval === false`).
 */
export function shouldRouteConfigBackupImportNative(
  mode: ConfigImportMode,
  requiresHostApproval?: boolean | null,
): boolean {
  return mode === 'replace_settings' || requiresHostApproval !== false
}

/**
 * Wave 3.4A fail-closed routing (`ApplyEcosystemImport`):
 * Route via `hex_native_command` whenever `overwriteConflicts === true`, selected items are unknown,
 * or any selected item is an `mcp_server` or has `diff_status === 'conflict'`.
 */
export function shouldRouteEcosystemImportNative(
  selectedItems: readonly EcosystemImportItem[] | null | undefined,
  overwriteConflicts: boolean,
): boolean {
  if (overwriteConflicts || !selectedItems) return true
  return selectedItems.some((item) => item.kind === 'mcp_server' || item.diff_status === 'conflict')
}

export function normalizeOptionalNote(note: string | null | undefined): string | null {
  if (note == null) return null
  // 233 e2644: whitespace-only note -> null; non-empty note MUST be preserved verbatim without trimming.
  return note.trim().length > 0 ? note : null
}

export function hasForgedHostReceipt(req: CommandRequest): boolean {
  if ('host_approval_receipt_id' in req && req.host_approval_receipt_id != null) {
    return true
  }
  if (req.op === 'create_git_commit' && req.hook_approval_receipt_id != null) {
    return true
  }
  if (
    req.op === 'run_git_stash_op' &&
    req.stash_op.kind === 'drop' &&
    req.stash_op.host_approval_receipt_id != null
  ) {
    return true
  }
  if (req.op === 'complete_connector_auth' && req.credential_receipt_id != null) {
    return true
  }
  return false
}

export function assertCommandChannelAllowed(
  channel: 'hex_command' | 'hex_native_command',
  req: CommandRequest,
): void {
  if (PROHIBITED_DIRECT_OPS.has(req.op)) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `Prohibited command "${req.op}" cannot be dispatched over ${channel}`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (hasForgedHostReceipt(req)) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `Renderer MUST NOT supply forged host receipt IDs on ${channel}`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (channel === 'hex_command') {
    if (ALWAYS_NATIVE_OPS.has(req.op)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: `Command "${req.op}" requires hex_native_command`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'resolve_tool_approval' && req.resolution === 'approved_session') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'ApprovedSession tool approval requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (
      req.op === 'update_app_settings' &&
      req.patch.launch_at_login !== undefined &&
      req.patch.launch_at_login !== null
    ) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'Explicit launch_at_login update requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'test_service' && req.mode === 'minimal_generation') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'TestService(minimal_generation) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'apply_config_backup_import' && req.mode === 'replace_settings') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'ApplyConfigBackupImport(replace_settings) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'apply_ecosystem_import' && req.overwrite_conflicts === true) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'ApplyEcosystemImport(overwrite_conflicts=true) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'run_git_stash_op' && req.stash_op.kind === 'drop') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'RunGitStashOp(drop) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (
      req.op === 'upsert_external_mcp_server' &&
      shouldRouteUpsertExternalMcpNative(req.input)
    ) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'UpsertExternalMcpServer(stdio, enabled=true) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'upsert_user_hook' && shouldRouteUpsertUserHookNative(req.spec)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'UpsertUserHook(enabled=true) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'update_group_task' && shouldRouteUpdateGroupTaskNative(req)) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'UpdateGroupTask(force_reason) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (req.op === 'run_git_sync_op' && req.sync_op.kind === 'push') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'RunGitSyncOp(push) requires hex_native_command',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    return
  }

  // hex_native_command allowlist
  if (!NATIVE_ALLOWED_OPS.has(req.op)) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `Command "${req.op}" is not permitted on hex_native_command`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (req.op === 'test_service' && req.mode !== 'minimal_generation') {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: 'TestService(catalog) must use hex_command, not hex_native_command',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (req.op === 'run_git_stash_op' && req.stash_op.kind !== 'drop') {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `RunGitStashOp(${req.stash_op.kind}) must use hex_command, not hex_native_command`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (
    req.op === 'upsert_external_mcp_server' &&
    !shouldRouteUpsertExternalMcpNative(req.input)
  ) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: 'UpsertExternalMcpServer only permits hex_native_command when transport_kind=stdio and enabled=true',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (req.op === 'upsert_user_hook' && !shouldRouteUpsertUserHookNative(req.spec)) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: 'UpsertUserHook only permits hex_native_command when enabled=true',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (req.op === 'update_group_task' && !shouldRouteUpdateGroupTaskNative(req)) {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: 'UpdateGroupTask only permits hex_native_command when force_reason is non-empty',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (req.op === 'run_git_sync_op' && req.sync_op.kind !== 'push') {
    throw new ProtocolErrorException({
      code: 'unauthorized',
      message: `RunGitSyncOp(${req.sync_op.kind}) must use hex_command, not hex_native_command`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
}

export function normalizeCommandForWire(req: CommandRequest): CommandRequest {
  switch (req.op) {
    case 'resolve_needs_you': {
      const normalizedDecision =
        req.decision.kind === 'confirm_recovery'
          ? { ...req.decision, new_command_id: null }
          : req.decision
      return {
        op: 'resolve_needs_you',
        item_id: req.item_id,
        decision: normalizedDecision,
        note: normalizeOptionalNote(req.note),
        host_approval_receipt_id: null,
      }
    }
    case 'complete_connector_auth':
      return {
        op: 'complete_connector_auth',
        command_id: req.command_id,
        connector_id: req.connector_id,
        challenge_id: req.challenge_id,
        credential_receipt_id: null,
      }
    case 'resolve_tool_approval':
      return {
        op: 'resolve_tool_approval',
        session_id: req.session_id,
        approval_id: req.approval_id,
        resolution: req.resolution,
        note: normalizeOptionalNote(req.note),
        host_approval_receipt_id: null,
      }
    case 'set_session_permission_mode':
      return {
        op: 'set_session_permission_mode',
        session_id: req.session_id,
        mode: req.mode,
        host_approval_receipt_id: null,
      }
    case 'update_app_settings':
      return {
        op: 'update_app_settings',
        patch: req.patch,
        host_approval_receipt_id: null,
      }
    case 'add_mcp_server':
    case 'approve_workspace_mcp_config':
    case 'upsert_external_mcp_server':
    case 'upsert_user_hook':
    case 'approve_workspace_hook_config':
    case 'upsert_cli_adapter_manifest':
    case 'switch_session_account':
      return {
        ...req,
        host_approval_receipt_id: null,
      }
    case 'create_skill':
      return {
        ...req,
        host_approval_receipt_id: null,
      }
    case 'prepare_app_update_restart':
    case 'apply_config_backup_import':
    case 'apply_ecosystem_import':
    case 'discard_git_working_paths':
    case 'run_git_sync_op':
      return {
        ...req,
        host_approval_receipt_id: null,
      }
    case 'create_git_commit':
      return {
        ...req,
        hook_approval_receipt_id: null,
      }
    case 'run_git_stash_op':
      return req.stash_op.kind === 'drop'
        ? { ...req, stash_op: { ...req.stash_op, host_approval_receipt_id: null } }
        : req
    case 'update_group_task': {
      const normalizedForceReason =
        typeof req.force_reason === 'string' && req.force_reason.trim().length > 0
          ? req.force_reason.trim()
          : null
      return {
        op: 'update_group_task',
        task_id: req.task_id,
        expected_rev: req.expected_rev,
        title: req.title ?? null,
        done_means: req.done_means ?? null,
        status: req.status ?? null,
        priority: req.priority ?? null,
        owner_bot_id: req.owner_bot_id ?? null,
        linked_turn_id: req.linked_turn_id ?? null,
        linked_rel_paths: req.linked_rel_paths ?? null,
        force_reason: normalizedForceReason,
      }
    }
    case 'send_message':
      return {
        ...req,
        attachments: filterOutboundInlineAttachments(req.attachments),
      }
    default:
      return req
  }
}

const MICRO_USD_PER_USD = 1_000_000

/**
 * Exact lossless USD decimal string -> integer micro-USD (`1 USD = 1_000_000`).
 * Blank input returns `null` (disabled/unset). Rejects invalid/negative/>6 decimals with `undefined`.
 */
export function parseUsdToMicroUsd(raw: string): SafeU64 | null | undefined {
  const trimmed = raw.trim()
  if (trimmed.length === 0) return null
  if (!/^\d+(?:\.\d{0,6})?$/.test(trimmed)) return undefined
  const [wholeStr, fracStr = ''] = trimmed.split('.')
  const whole = Number(wholeStr)
  const fracPadded = (fracStr + '000000').slice(0, 6)
  const frac = Number(fracPadded)
  if (!Number.isSafeInteger(whole) || !Number.isSafeInteger(frac)) return undefined
  const micro = whole * MICRO_USD_PER_USD + frac
  if (!isSafeU64(micro)) return undefined
  return micro
}

/** Exact lossless integer micro-USD -> human USD input string (zero float drift). */
export function formatMicroUsdToUsdInput(microUsd: SafeU64 | null | undefined): string {
  if (microUsd == null || !isSafeU64(microUsd)) return ''
  const whole = Math.floor(microUsd / MICRO_USD_PER_USD)
  const rem = microUsd % MICRO_USD_PER_USD
  if (rem === 0) return String(whole)
  const frac = String(rem).padStart(6, '0').replace(/0+$/, '')
  return `${whole}.${frac}`
}

/** Validates `SpendGuardrails.max_tool_steps_per_turn` (`1..=200`). Returns `undefined` when out of bounds. */
export function parseMaxToolSteps(raw: string | number): number | undefined {
  const n = typeof raw === 'number' ? raw : Number(raw.trim())
  if (!Number.isInteger(n) || n < MIN_TOOL_STEPS_PER_TURN || n > MAX_TOOL_STEPS_PER_TURN) {
    return undefined
  }
  return n
}
