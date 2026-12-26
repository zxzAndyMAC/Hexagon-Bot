// Unit tests for Wave 3.2A / D41 / Frozen R5 / §七 privileged command routing & wire normalization.
import { describe, expect, it } from 'vitest'
import type { AppSettings, CommandRequest } from '@hexagon/protocol-ts'
import {
  assertCommandChannelAllowed,
  formatMicroUsdToUsdInput,
  normalizeCommandForWire,
  normalizeOptionalNote,
  parseMaxToolSteps,
  parseUsdToMicroUsd,
  shouldRouteAppSettingsNative,
  shouldRoutePermissionModeNative,
  shouldRouteTestServiceNative,
  shouldRouteToolApprovalNative,
  shouldRouteUpdateGroupTaskNative,
  shouldRouteUpsertUserHookNative,
} from './nativeCommandRouting'

function baseSettings(overrides?: Partial<AppSettings>): AppSettings {
  return {
    default_autonomy_tier: 'l1',
    apfs_external_cache_enabled: false,
    require_hook_sha256_verification: true,
    anti_poisoning_guard_enabled: true,
    update_check_cadence: 'daily',
    low_battery_guard_enabled: true,
    completion_sound_enabled: true,
    default_auto_compact_threshold_pct: 80,
    image_generation_route: null,
    send_shortcut_mode: 'enter',
    spend_guardrails: {
      daily_warn_micro_usd: 5_000_000,
      daily_hard_cap_micro_usd: 10_000_000,
      monthly_hard_cap_micro_usd: 100_000_000,
      max_tool_steps_per_turn: 40,
      group_loop_breaker_enabled: true,
    },
    close_to_tray: true,
    launch_at_login: false,
    preferred_editor: null,
    preferred_terminal: null,
    ...overrides,
  }
}

describe('nativeCommandRouting — Frozen R5 + §七 privileged routing rules', () => {
  it('§七 TestService dual-channel orthogonal routing: minimal_generation -> hex_native_command, catalog -> hex_command', () => {
    expect(shouldRouteTestServiceNative('minimal_generation')).toBe(true)
    expect(shouldRouteTestServiceNative('catalog')).toBe(false)

    const minimalCmd: CommandRequest = {
      op: 'test_service',
      service_or_draft_id: 'svc-1',
      mode: 'minimal_generation',
      model_id: 'claude-sonnet-4-5',
    }
    const catalogCmd: CommandRequest = {
      op: 'test_service',
      service_or_draft_id: 'svc-1',
      mode: 'catalog',
      model_id: null,
    }

    expect(() => assertCommandChannelAllowed('hex_native_command', minimalCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_command', minimalCmd)).toThrow(/hex_native_command/)

    expect(() => assertCommandChannelAllowed('hex_command', catalogCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_native_command', catalogCmd)).toThrow(/hex_command/)
  })

  it('Rule 1 ResolveToolApproval: ApprovedSession always native, ApprovedOnce native when either entry or detail requires receipt, Rejected stays hex_command', () => {
    expect(shouldRouteToolApprovalNative('approved_session', false, false)).toBe(true)
    expect(shouldRouteToolApprovalNative('approved_session', true, true)).toBe(true)

    expect(shouldRouteToolApprovalNative('approved_once', false, false)).toBe(false)
    expect(shouldRouteToolApprovalNative('approved_once', true, false)).toBe(true)
    expect(shouldRouteToolApprovalNative('approved_once', false, true)).toBe(true)
    expect(shouldRouteToolApprovalNative('approved_once', true, true)).toBe(true)

    expect(shouldRouteToolApprovalNative('rejected', true, true)).toBe(false)
    expect(shouldRouteToolApprovalNative('rejected', false, false)).toBe(false)

    const sessionCmd: CommandRequest = {
      op: 'resolve_tool_approval',
      session_id: 'sess-1',
      approval_id: 'appr-1',
      resolution: 'approved_session',
      note: '  ok  ',
      host_approval_receipt_id: null,
    }
    expect(() => assertCommandChannelAllowed('hex_command', sessionCmd)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', sessionCmd)).not.toThrow()

    // Non-empty note preserved verbatim; whitespace-only becomes null
    expect(normalizeOptionalNote('  keep spacing  ')).toBe('  keep spacing  ')
    expect(normalizeOptionalNote('   \t\n ')).toBeNull()
    expect(normalizeOptionalNote(null)).toBeNull()
  })

  it('Rules 2 & 3 AddMcpServer and CreateSkill ALWAYS require hex_native_command and forbid forged host receipts', () => {
    const addMcp: CommandRequest = {
      op: 'add_mcp_server',
      name: 'docs-mcp',
      transport: { kind: 'stdio', command: 'npx', args: ['-y', 'mcp-docs'], env_keys: ['DOCS_TOKEN'] },
      secret_refs: [],
      host_approval_receipt_id: null,
    }
    const createSkill: CommandRequest = {
      op: 'create_skill',
      name: 'audit-helper',
      trigger_description: 'Run audit checklist',
      scope: { kind: 'global' },
      body_markdown: '# Audit\nCheck invariants.',
      host_approval_receipt_id: null,
    }

    expect(() => assertCommandChannelAllowed('hex_command', addMcp)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', addMcp)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_command', createSkill)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', createSkill)).not.toThrow()

    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        ...addMcp,
        host_approval_receipt_id: 'forged-receipt',
      }),
    ).toThrow(/forged host receipt/i)
  })

  it('Rule 4 SetSessionPermissionMode: ONLY escalations to WorkspaceAuto or FullAutonomy route to hex_native_command', () => {
    // ReadOnlyPlan -> ControlledApproval stays on hex_command
    expect(shouldRoutePermissionModeNative('read_only_plan', 'controlled_approval')).toBe(false)
    // Same-tier and downgrades stay on hex_command
    expect(shouldRoutePermissionModeNative('workspace_auto', 'workspace_auto')).toBe(false)
    expect(shouldRoutePermissionModeNative('full_autonomy', 'workspace_auto')).toBe(false)
    expect(shouldRoutePermissionModeNative('full_autonomy', 'read_only_plan')).toBe(false)
    expect(shouldRoutePermissionModeNative('controlled_approval', 'read_only_plan')).toBe(false)
    // Escalations into workspace_auto or full_autonomy route to hex_native_command
    expect(shouldRoutePermissionModeNative('read_only_plan', 'workspace_auto')).toBe(true)
    expect(shouldRoutePermissionModeNative('controlled_approval', 'workspace_auto')).toBe(true)
    expect(shouldRoutePermissionModeNative('controlled_approval', 'full_autonomy')).toBe(true)
    expect(shouldRoutePermissionModeNative('workspace_auto', 'full_autonomy')).toBe(true)
  })

  it('Rule 5 UpdateAppSettings: L0->L1 stays on hex_command; >=L2, safety disables, cap raises/removals, step raises, and explicit launch_at_login route to hex_native_command', () => {
    const l0 = baseSettings({ default_autonomy_tier: 'l0' })
    const cur = baseSettings()

    // L0 -> L1 stays on hex_command
    expect(shouldRouteAppSettingsNative(l0, { default_autonomy_tier: 'l1' })).toBe(false)
    // Ordinary non-privileged patches stay on hex_command
    expect(shouldRouteAppSettingsNative(cur, { send_shortcut_mode: 'cmd_enter' })).toBe(false)
    expect(shouldRouteAppSettingsNative(cur, { close_to_tray: false })).toBe(false)
    expect(shouldRouteAppSettingsNative(cur, { preferred_editor: { op: 'set', value: 'cursor' } })).toBe(false)
    expect(shouldRouteAppSettingsNative(cur, { preferred_terminal: { op: 'clear' } })).toBe(false)
    // Tightening spend caps or lowering max steps stays on hex_command
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 5_000_000,
          monthly_hard_cap_micro_usd: 50_000_000,
          max_tool_steps_per_turn: 25,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(false)
    // Downgrading autonomy L3 -> L2 stays on hex_command
    expect(
      shouldRouteAppSettingsNative(baseSettings({ default_autonomy_tier: 'l3' }), { default_autonomy_tier: 'l2' }),
    ).toBe(false)

    // Escalating autonomy to >= L2 routes to hex_native_command
    expect(shouldRouteAppSettingsNative(l0, { default_autonomy_tier: 'l2' })).toBe(true)
    expect(shouldRouteAppSettingsNative(cur, { default_autonomy_tier: 'l2' })).toBe(true)
    expect(shouldRouteAppSettingsNative(cur, { default_autonomy_tier: 'l3' })).toBe(true)

    // Disabling safety switches (true -> false, or when current is absent) routes to hex_native_command
    expect(shouldRouteAppSettingsNative(cur, { require_hook_sha256_verification: false })).toBe(true)
    expect(shouldRouteAppSettingsNative(null, { require_hook_sha256_verification: false })).toBe(true)
    expect(shouldRouteAppSettingsNative(cur, { anti_poisoning_guard_enabled: false })).toBe(true)
    expect(shouldRouteAppSettingsNative(null, { anti_poisoning_guard_enabled: false })).toBe(true)
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 10_000_000,
          monthly_hard_cap_micro_usd: 100_000_000,
          max_tool_steps_per_turn: 40,
          group_loop_breaker_enabled: false,
        },
      }),
    ).toBe(true)

    // Tightening spend_guardrails caps when group_loop_breaker_enabled is ALREADY false (false -> false) stays on hex_command!
    const alreadyDisabledSafety = baseSettings({
      require_hook_sha256_verification: false,
      anti_poisoning_guard_enabled: false,
      spend_guardrails: {
        daily_warn_micro_usd: 5_000_000,
        daily_hard_cap_micro_usd: 10_000_000,
        monthly_hard_cap_micro_usd: 100_000_000,
        max_tool_steps_per_turn: 40,
        group_loop_breaker_enabled: false,
      },
    })
    expect(shouldRouteAppSettingsNative(alreadyDisabledSafety, { require_hook_sha256_verification: false })).toBe(false)
    expect(shouldRouteAppSettingsNative(alreadyDisabledSafety, { anti_poisoning_guard_enabled: false })).toBe(false)
    expect(
      shouldRouteAppSettingsNative(alreadyDisabledSafety, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 5_000_000,
          monthly_hard_cap_micro_usd: 50_000_000,
          max_tool_steps_per_turn: 30,
          group_loop_breaker_enabled: false,
        },
      }),
    ).toBe(false)

    // Raising OR removing daily/monthly hard caps routes to hex_native_command
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 20_000_000,
          monthly_hard_cap_micro_usd: 100_000_000,
          max_tool_steps_per_turn: 40,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(true)
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: null,
          monthly_hard_cap_micro_usd: 100_000_000,
          max_tool_steps_per_turn: 40,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(true)
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 10_000_000,
          monthly_hard_cap_micro_usd: null,
          max_tool_steps_per_turn: 40,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(true)

    // Raising max_tool_steps_per_turn routes to hex_native_command
    expect(
      shouldRouteAppSettingsNative(cur, {
        spend_guardrails: {
          daily_hard_cap_micro_usd: 10_000_000,
          monthly_hard_cap_micro_usd: 100_000_000,
          max_tool_steps_per_turn: 60,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(true)

    // Explicit launch_at_login (true OR false) ALWAYS routes to hex_native_command
    expect(shouldRouteAppSettingsNative(cur, { launch_at_login: true })).toBe(true)
    expect(shouldRouteAppSettingsNative(cur, { launch_at_login: false })).toBe(true)
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'update_app_settings',
        patch: { launch_at_login: false },
        host_approval_receipt_id: null,
      }),
    ).toThrow(/hex_native_command/)
  })

  it('preserves 233 invariants: strips staged_asset from send_message, forces null receipts, and blocks prohibited direct ops', () => {
    const normalizedSend = normalizeCommandForWire({
      op: 'send_message',
      session_id: 'sess-1',
      text: 'hello',
      attachments: [
        {
          kind: 'staged_asset',
          attachment_id: 'asset-1',
          asset_kind: 'image',
          display_name: 'a.png',
          mime_type: 'image/png',
          byte_len: 120,
          preview_hash: '0'.repeat(64),
        },
        { kind: 'file_ref', display_path: 'README.md', mime_type: 'text/markdown', byte_len: 42 },
      ],
      attachment_tokens: ['tok-1'],
      mentions: [],
    })
    expect(normalizedSend.op === 'send_message' && normalizedSend.attachments).toHaveLength(1)
    expect(normalizedSend.op === 'send_message' && normalizedSend.attachments[0].kind).toBe('file_ref')

    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'bind_workspace_path',
        raw_path: '/etc/passwd',
      }),
    ).toThrow(/Prohibited command/)
  })

  it('converts USD <-> micro-USD losslessly without floating-point drift and validates max_tool_steps_per_turn (1..=200)', () => {
    expect(parseUsdToMicroUsd('')).toBeNull()
    expect(parseUsdToMicroUsd('   ')).toBeNull()
    expect(parseUsdToMicroUsd('0')).toBe(0)
    expect(parseUsdToMicroUsd('1.1')).toBe(1_100_000)
    expect(parseUsdToMicroUsd('19.99')).toBe(19_990_000)
    expect(parseUsdToMicroUsd('0.000001')).toBe(1)
    expect(parseUsdToMicroUsd('12345.678901')).toBe(12_345_678_901)
    expect(parseUsdToMicroUsd('-5')).toBeUndefined()
    expect(parseUsdToMicroUsd('1.0000001')).toBeUndefined()
    expect(parseUsdToMicroUsd('abc')).toBeUndefined()

    expect(formatMicroUsdToUsdInput(null)).toBe('')
    expect(formatMicroUsdToUsdInput(0)).toBe('0')
    expect(formatMicroUsdToUsdInput(1_100_000)).toBe('1.1')
    expect(formatMicroUsdToUsdInput(19_990_000)).toBe('19.99')
    expect(formatMicroUsdToUsdInput(1)).toBe('0.000001')

    expect(parseMaxToolSteps(1)).toBe(1)
    expect(parseMaxToolSteps(200)).toBe(200)
    expect(parseMaxToolSteps('40')).toBe(40)
    expect(parseMaxToolSteps(0)).toBeUndefined()
    expect(parseMaxToolSteps(201)).toBeUndefined()
    expect(parseMaxToolSteps('12.5')).toBeUndefined()
  })

  it('P1B-UI-SYNC: enforces native routing & forged-receipt rejection for approve_workspace_hook_config, upsert_user_hook, and update_group_task force-close', () => {
    const approveHookCmd: CommandRequest = {
      op: 'approve_workspace_hook_config',
      workspace_scope_id: 'ws-1',
      rel_path: '.hexagon/hooks.json',
      expected_sha256: 'a'.repeat(64),
      host_approval_receipt_id: null,
    }
    expect(() => assertCommandChannelAllowed('hex_command', approveHookCmd)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', approveHookCmd)).not.toThrow()
    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        ...approveHookCmd,
        host_approval_receipt_id: 'forged-hook-approval',
      }),
    ).toThrow(/forged host receipt/i)
    expect(
      normalizeCommandForWire({
        ...approveHookCmd,
        host_approval_receipt_id: 'forged-hook-approval',
      }),
    ).toMatchObject({ op: 'approve_workspace_hook_config', host_approval_receipt_id: null })

    const enabledHookCmd: CommandRequest = {
      op: 'upsert_user_hook',
      spec: {
        hook_id: 'hook-exec-1',
        scope: { kind: 'user_global' },
        event: 'pre_tool_use',
        tool_matcher_glob: 'bash*',
        path_matcher_glob: null,
        command: '/usr/local/bin/guard',
        args: [],
        timeout_ms: 5000,
        on_failure: 'fail_closed',
        run_async: false,
        enabled: true,
      },
      host_approval_receipt_id: null,
    }
    const disabledHookCmd: CommandRequest = {
      ...enabledHookCmd,
      spec: { ...enabledHookCmd.spec, enabled: false },
    }
    expect(shouldRouteUpsertUserHookNative(enabledHookCmd.spec)).toBe(true)
    expect(shouldRouteUpsertUserHookNative(disabledHookCmd.spec)).toBe(false)

    expect(() => assertCommandChannelAllowed('hex_command', enabledHookCmd)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', enabledHookCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_command', disabledHookCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_native_command', disabledHookCmd)).toThrow(/enabled=true/)
    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        ...enabledHookCmd,
        host_approval_receipt_id: 'forged-user-hook',
      }),
    ).toThrow(/forged host receipt/i)

    const forceCloseTaskCmd: CommandRequest = {
      op: 'update_group_task',
      task_id: 'gtask-1',
      expected_rev: 1,
      status: 'done',
      force_reason: 'Owner verified completion manually',
    }
    const normalTaskCmd: CommandRequest = {
      op: 'update_group_task',
      task_id: 'gtask-1',
      expected_rev: 1,
      status: 'waiting',
      force_reason: null,
    }
    expect(shouldRouteUpdateGroupTaskNative(forceCloseTaskCmd)).toBe(true)
    expect(shouldRouteUpdateGroupTaskNative(normalTaskCmd)).toBe(false)
    expect(shouldRouteUpdateGroupTaskNative({ force_reason: '   ' })).toBe(false)

    expect(() => assertCommandChannelAllowed('hex_command', forceCloseTaskCmd)).toThrow(/hex_native_command/)
    expect(() => assertCommandChannelAllowed('hex_native_command', forceCloseTaskCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_command', normalTaskCmd)).not.toThrow()
    expect(() => assertCommandChannelAllowed('hex_native_command', normalTaskCmd)).toThrow(/force_reason/)

    const forgedForceClose = {
      ...forceCloseTaskCmd,
      host_approval_receipt_id: 'forged-task-receipt',
    } as CommandRequest
    expect(() => assertCommandChannelAllowed('hex_native_command', forgedForceClose)).toThrow(
      /forged host receipt/i,
    )
    expect(normalizeCommandForWire(forgedForceClose)).not.toHaveProperty('host_approval_receipt_id')
  })
})
