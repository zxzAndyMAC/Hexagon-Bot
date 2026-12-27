// Wave 3 TauriTransport & Store IPC Contract Tests:
// - Fail-closed blocking of prohibited ops on both `command()` and `nativeCommand()`
// - `hex_native_command` routing & receipt/note normalization for NeedsYou & Connector auth
// - `hex_confirm_backend_update` camelCase `{ requestId, planId, expectedPin }` + request_id echo check
// - `hex_cli_status({})`, `hex_install_cli({})`, `hex_enable_notifications({})` strict `{}` payload
// - `user_cancelled` gentle restore without red error toast
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  BackendUpdatePlan,
  CommandRequest,
  CommandResponse,
  NeedsYouEntry,
  ProtocolError,
  ServerFrame,
} from '@hexagon/protocol-ts'
import { TauriTransport, type TauriBridge } from './tauriTransport'
import { DemoTransport } from './demoTransport'
import { ProtocolErrorException, type HexClient } from './client'
import { useAppStore } from '@/store'

function makeBridge(invokeImpl = vi.fn()): { bridge: TauriBridge; invoke: ReturnType<typeof vi.fn> } {
  return {
    invoke: invokeImpl,
    bridge: {
      invoke: invokeImpl,
      listen: vi.fn().mockResolvedValue(() => {}),
    },
  }
}

function makeAckFrame(requestId: string, result: CommandResponse): ServerFrame {
  return {
    type: 'command_ack',
    request_id: requestId,
    result,
  }
}

function wrapDemoClient(demo: DemoTransport, overrides: Partial<HexClient>): HexClient {
  return Object.assign(Object.create(Object.getPrototypeOf(demo)) as DemoTransport, demo, overrides)
}

describe('Wave 3 TauriTransport & Store IPC Contracts', () => {
  beforeEach(() => {
    useAppStore.setState({ toasts: [] })
  })

  afterEach(async () => {
    await useAppStore.getState().setClient(new DemoTransport())
  })

  it('blocks prohibited ops fail-closed on BOTH command() and nativeCommand()', async () => {
    const { bridge, invoke } = makeBridge()
    const t = new TauriTransport(bridge)

    const blockedCommands: CommandRequest[] = [
      { op: 'bind_workspace_path', raw_path: '/tmp/repo' },
      {
        op: 'execute_approved_scm_hook',
        plan_id: 'plan-1',
        worktree_id: 'wt-1',
        expected_combined_digest: '0'.repeat(64),
        verified_identities: [],
        hooks_enabled_by_user: true,
      },
      {
        op: 'resolve_recovery_checkpoint',
        command_id: 'cmd-1',
        action_id: 'act-1',
        decision: 'abandon',
      },
      {
        op: 'confirm_backend_update',
        plan_id: 'plan-1',
        expected_pin: '0'.repeat(64),
        approval_receipt_id: 'forged',
      },
    ]

    for (const cmd of blockedCommands) {
      await expect(t.command(cmd)).rejects.toMatchObject({ protocolError: { code: 'unauthorized' } })
      await expect(t.nativeCommand(cmd)).rejects.toMatchObject({ protocolError: { code: 'unauthorized' } })
    }

    // Native-only ops and forged receipts on BOTH command() and nativeCommand() are blocked fail-closed
    await expect(
      t.command({ op: 'begin_credential_enrollment', draft_id: 'draft-1' }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)

    await expect(
      t.command({
        op: 'resolve_needs_you',
        item_id: 'ny-1',
        decision: { kind: 'approve' },
        host_approval_receipt_id: 'forged-receipt',
      }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)

    await expect(
      t.nativeCommand({
        op: 'resolve_needs_you',
        item_id: 'ny-1',
        decision: { kind: 'approve' },
        host_approval_receipt_id: 'forged-receipt',
      }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)

    expect(invoke).not.toHaveBeenCalled()
  })

  it('normalizes resolve_needs_you on hex_native_command (null receipts, verbatim note vs null whitespace)', async () => {
    const invoke = vi.fn().mockImplementation(async (_cmd: string, args: { frame: { request_id: string } }) =>
      makeAckFrame(args.frame.request_id, {
        op: 'needs_you_resolved',
        receipt: { item_id: 'ny-1', host_approval_receipt_id: null, resolved_at_ms: Date.now() },
      }),
    )
    const { bridge } = makeBridge(invoke)
    const t = new TauriTransport(bridge)

    // 1. Whitespace-only note -> null; new_command_id -> null; host_approval_receipt_id -> null
    await t.nativeCommand({
      op: 'resolve_needs_you',
      item_id: 'ny-1',
      decision: { kind: 'confirm_recovery', decision: 'confirm_resume', new_command_id: 'forged' },
      note: '   \t\n  ',
      host_approval_receipt_id: null,
    })

    expect(invoke).toHaveBeenCalledTimes(1)
    const [cmdName1, args1] = invoke.mock.calls[0]
    expect(cmdName1).toBe('hex_native_command')
    const sentCmd1 = args1.frame.command
    expect(sentCmd1.host_approval_receipt_id).toBeNull()
    expect(sentCmd1.note).toBeNull()
    expect(sentCmd1.decision.new_command_id).toBeNull()

    // 2. Non-empty note with leading/trailing spaces -> preserved VERBATIM (no trimming!)
    await t.nativeCommand({
      op: 'resolve_needs_you',
      item_id: 'ny-2',
      decision: { kind: 'approve' },
      note: '  verified commit hook  ',
      host_approval_receipt_id: null,
    })
    const [, args2] = invoke.mock.calls[1]
    expect(args2.frame.command.note).toBe('  verified commit hook  ')
  })

  it('calls hex_confirm_backend_update with exact camelCase keys and verifies request_id echo', async () => {
    const invoke = vi.fn()
    const { bridge } = makeBridge(invoke)
    const t = new TauriTransport(bridge)

    invoke.mockImplementationOnce(async (_cmd: string, args: { requestId: string }) =>
      makeAckFrame(args.requestId, {
        op: 'backend_update_confirmed',
        plan_id: 'plan-42',
        backend_id: 'claude-code',
        started_at_ms: Date.now(),
      }),
    )
    const okRes = await t.confirmBackendUpdate({
      planId: 'plan-42',
      expectedPin: 'a'.repeat(64),
    })
    expect(okRes.op).toBe('backend_update_confirmed')
    const [cmdName, payload] = invoke.mock.calls[0]
    expect(cmdName).toBe('hex_confirm_backend_update')
    expect(Object.keys(payload).sort()).toEqual(['expectedPin', 'planId', 'requestId'])
    expect(payload.planId).toBe('plan-42')
    expect(payload.expectedPin).toBe('a'.repeat(64))

    // Mismatched request_id echo -> fails closed!
    invoke.mockResolvedValueOnce(
      makeAckFrame('wrong-echo-id', {
        op: 'backend_update_confirmed',
        plan_id: 'plan-43',
        backend_id: 'claude-code',
        started_at_ms: Date.now(),
      }),
    )
    await expect(
      t.confirmBackendUpdate({
        planId: 'plan-43',
        expectedPin: 'b'.repeat(64),
      }),
    ).rejects.toBeInstanceOf(ProtocolErrorException)
  })

  it('passes strictly empty {} to hex_cli_status, hex_install_cli, and hex_enable_notifications', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ status: 'unavailable' })
      .mockResolvedValueOnce({ status: 'unavailable' })
      .mockResolvedValueOnce(undefined)
    const { bridge } = makeBridge(invoke)
    const t = new TauriTransport(bridge)

    const s1 = await t.cliStatus()
    expect(s1.status).toBe('unavailable')
    expect(invoke).toHaveBeenNthCalledWith(1, 'hex_cli_status', {}, { headers: { 'X-Hexagon-Locale': expect.any(String) } })

    const s2 = await t.installCli()
    expect(s2.status).toBe('unavailable')
    expect(invoke).toHaveBeenNthCalledWith(2, 'hex_install_cli', {}, { headers: { 'X-Hexagon-Locale': expect.any(String) } })

    await t.enableNotifications()
    expect(invoke).toHaveBeenNthCalledWith(3, 'hex_enable_notifications', {}, { headers: { 'X-Hexagon-Locale': expect.any(String) } })
  })

  it('routes CompleteConnectorAuth strictly by plan.uses_local_delegate (false -> nativeCommand, true -> command)', async () => {
    const demo = new DemoTransport()
    const commandSpy = vi.fn()
    const nativeSpy = vi.fn()

    const mockClient = wrapDemoClient(demo, {
      mode: 'tauri',
      command: commandSpy.mockImplementation(async (cmd: CommandRequest) => {
        if (cmd.op === 'prepare_connector_auth') {
          return {
            op: 'connector_auth_prepared' as const,
            plan: {
              connector_id: 'conn-1',
              challenge_id: 'chal-1',
              kind: 'github' as const,
              authorize_url: 'https://github.com/login/oauth/authorize',
              uses_local_delegate: false,
              expires_at_ms: Date.now() + 60_000,
            },
          }
        }
        return demo.command(cmd)
      }),
      nativeCommand: nativeSpy.mockResolvedValue({
        op: 'connector_auth_completed' as const,
        connector: {
          id: 'conn-1',
          kind: 'github' as const,
          display_name: 'GitHub',
          status: 'connected' as const,
          account_display: '@octocat',
          scopes: ['repo'],
          brand_key: 'github',
          rev: 2,
        },
      }),
    })

    await useAppStore.getState().setClient(mockClient)
    await useAppStore.getState().connectConnector('github', ['repo'])
    expect(nativeSpy).toHaveBeenCalledTimes(1)
    expect(nativeSpy.mock.calls[0][0].op).toBe('complete_connector_auth')
    expect(nativeSpy.mock.calls[0][0].credential_receipt_id).toBeNull()

    // Case B: uses_local_delegate = true -> regular hex_command with credential_receipt_id: null
    commandSpy.mockClear()
    nativeSpy.mockClear()
    commandSpy.mockImplementation(async (cmd: CommandRequest) => {
      if (cmd.op === 'prepare_connector_auth') {
        return {
          op: 'connector_auth_prepared' as const,
          plan: {
            connector_id: 'conn-2',
            challenge_id: 'chal-2',
            kind: 'github' as const,
            authorize_url: null,
            uses_local_delegate: true,
            expires_at_ms: Date.now() + 60_000,
          },
        }
      }
      if (cmd.op === 'complete_connector_auth') {
        return {
          op: 'connector_auth_completed' as const,
          connector: {
            id: 'conn-2',
            kind: 'github' as const,
            display_name: 'GitHub CLI',
            status: 'connected' as const,
            account_display: '@local-gh',
            scopes: ['repo'],
            brand_key: 'github',
            rev: 2,
          },
        }
      }
      return demo.command(cmd)
    })

    await useAppStore.getState().connectConnector('github', ['repo'])
    expect(nativeSpy).not.toHaveBeenCalled()
    const completeCall = commandSpy.mock.calls.find((c) => c[0].op === 'complete_connector_auth')
    expect(completeCall).toBeDefined()
    expect(completeCall![0].credential_receipt_id).toBeNull()
  })

  it('restores UI gracefully with ZERO error toast when native approval returns user_cancelled', async () => {
    const demo = new DemoTransport()
    const cancelledErr: ProtocolError = {
      code: 'user_cancelled',
      message: 'User cancelled native authorization dialog',
      details: null,
      retryable: true,
      recovery_action: { kind: 'none' },
    }
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        mode: 'tauri',
        nativeCommand: vi.fn().mockRejectedValue(new ProtocolErrorException(cancelledErr)),
        confirmBackendUpdate: vi.fn().mockRejectedValue(new ProtocolErrorException(cancelledErr)),
      }),
    )
    useAppStore.setState({ toasts: [] })

    const entry: NeedsYouEntry = {
      item_id: 'ny-cancel-1',
      severity: 'high',
      title: 'Approve pre-push hook',
      summary: 'Run lint before push',
      workspace_scope_id: null,
      bot_id: null,
      requires_host_approval_receipt: true,
      rev: 1,
      created_at_ms: Date.now(),
      detail: {
        kind: 'hook_approval',
        summary: {
          plan_id: 'plan-hook-1',
          worktree_id: 'wt-1',
          action: { kind: 'push', remote: 'origin' },
          combined_digest: 'e'.repeat(64),
          hooks: [],
          hooks_enabled_by_user: true,
          expires_at_ms: Date.now() + 60_000,
        },
      },
    }

    const res = await useAppStore.getState().resolveNeedsYou(entry, { kind: 'approve' })
    expect(res).toBe('cancelled')
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    const plan: BackendUpdatePlan = {
      plan_id: 'plan-c',
      backend_id: 'claude-code',
      from_version: '1.0.0',
      target_version: '1.1.0',
      channel: 'stable',
      install_path_kind: 'npm',
      expected_pin: 'c'.repeat(64),
      display_command: 'npm i -g @anthropic-ai/claude-code@1.1.0',
      rollback_hint: 'npm i -g @anthropic-ai/claude-code@1.0.0',
      runnable: true,
      expires_at_ms: Date.now() + 60_000,
    }
    const updOk = await useAppStore.getState().confirmBackendUpdate(plan)
    expect(updOk).toBe(false)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
  })
})
