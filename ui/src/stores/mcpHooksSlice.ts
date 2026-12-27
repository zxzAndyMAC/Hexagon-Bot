// Wave P1-B Store Slice: External MCP Servers, OAuth 2.1, Workspace `.mcp.json` approvals,
// User Custom `PreToolUse` / `PostToolUse` Hooks, and `.hexagon/hooks.json` approvals.
// Security invariants:
// - ZERO plaintext OAuth tokens or client secrets in state, storage, or logs.
// - Stdio MCP servers NEVER invoke OAuth 2.1 (`hex_mcp_oauth_start`).
// - `PreToolUse` hooks ALWAYS force `run_async = false`; timeout strictly `100..=30_000` ms.
// - Per-key busy locks cleared in `finally`; stale-client & monotonic request guards on all async paths.
import {
  DEFAULT_HOOK_TIMEOUT_MS,
  MAX_HOOK_TIMEOUT_MS,
  MIN_HOOK_TIMEOUT_MS,
  type HookWorkspaceApproval,
  type McpServerConfig,
  type McpServerDraftInput,
  type McpServerId,
  type McpWorkspaceApproval,
  type ProtocolError,
  type Sha256Hex,
  type UserHookDraftSynthesisResult,
  type UserToolHookSpec,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, type HexClient, type McpOAuthStartOutcome } from '@/transport/client'
import {
  requireNativeCommand,
  shouldRouteUpsertExternalMcpNative,
  shouldRouteUpsertUserHookNative,
} from '@/transport/nativeCommandRouting'

export const EMPTY_EXTERNAL_MCP_SERVERS: readonly McpServerConfig[] = Object.freeze([])
export const EMPTY_MCP_WORKSPACE_APPROVALS: readonly McpWorkspaceApproval[] = Object.freeze([])
export const EMPTY_USER_HOOKS: readonly UserToolHookSpec[] = Object.freeze([])
export const EMPTY_HOOK_WORKSPACE_APPROVALS: readonly HookWorkspaceApproval[] = Object.freeze([])

export interface McpOAuthNotice {
  tone: 'info' | 'ok' | 'err'
  text: string
  code?: ProtocolError['code']
}

export interface McpHooksSlice {
  externalMcpServers: McpServerConfig[]
  mcpWorkspaceApprovals: McpWorkspaceApproval[]
  externalMcpLoading: boolean
  externalMcpError: ProtocolError | null
  externalMcpBusyByKey: Record<string, boolean>
  mcpOAuthNoticeByServer: Record<string, McpOAuthNotice>

  userHooks: UserToolHookSpec[]
  hookWorkspaceApprovals: HookWorkspaceApproval[]
  userHooksLoading: boolean
  userHooksError: ProtocolError | null
  userHooksBusyByKey: Record<string, boolean>

  refreshExternalMcpServers: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<McpServerConfig[]>
  upsertExternalMcpServer: (input: McpServerDraftInput) => Promise<McpServerConfig | null>
  deleteExternalMcpServer: (serverId: McpServerId) => Promise<boolean>
  startExternalMcpOAuth: (serverId: McpServerId, extraScopes?: string[]) => Promise<McpOAuthStartOutcome | null>
  revokeExternalMcpOAuth: (serverId: McpServerId) => Promise<boolean>
  approveWorkspaceMcpConfig: (
    workspaceScopeId: WorkspaceScopeId,
    relPath: string,
    expectedSha256: Sha256Hex,
  ) => Promise<McpWorkspaceApproval | null>
  rejectWorkspaceMcpConfig: (workspaceScopeId: WorkspaceScopeId, relPath: string) => void

  refreshUserHooks: (workspaceScopeId?: WorkspaceScopeId | null) => Promise<UserToolHookSpec[]>
  upsertUserHook: (spec: UserToolHookSpec) => Promise<UserToolHookSpec | null>
  deleteUserHook: (hookId: string) => Promise<boolean>
  approveWorkspaceHookConfig: (
    workspaceScopeId: WorkspaceScopeId,
    relPath: string,
    expectedSha256: Sha256Hex,
  ) => Promise<HookWorkspaceApproval | null>
  rejectWorkspaceHookConfig: (workspaceScopeId: WorkspaceScopeId, relPath: string) => void
  synthesizeUserHookDraft: (
    prompt: string,
    workspaceScopeId?: WorkspaceScopeId | null,
  ) => Promise<UserHookDraftSynthesisResult | null>

  resetMcpHooksState: () => void
}

export interface McpHooksSliceHost extends McpHooksSlice {
  client: HexClient
  pushToast: (t: { tone: 'info' | 'ok' | 'err'; text: string; code?: string }) => number
  beginNativePrompt: () => void
  endNativePrompt: () => void
}

function approvalKey(workspaceScopeId: WorkspaceScopeId, relPath: string): string {
  return `${workspaceScopeId}::${relPath}`
}

export function createMcpHooksSlice<T extends McpHooksSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): McpHooksSlice {
  const reqSeq = new Map<string, number>()
  const mcpBusyKeys = new Set<string>()
  const hookBusyKeys = new Set<string>()
  // Tracks locally rejected workspace config digests (fail-closed: if sha256 changes, re-surfaces).
  const rejectedMcpDigests = new Map<string, Sha256Hex>()
  const rejectedHookDigests = new Map<string, Sha256Hex>()

  const bump = (key: string): number => {
    const next = (reqSeq.get(key) ?? 0) + 1
    reqSeq.set(key, next)
    return next
  }

  const isFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && reqSeq.get(key) === seq

  const setMcpBusy = (key: string, busy: boolean) => {
    if (busy) mcpBusyKeys.add(key)
    else mcpBusyKeys.delete(key)
    set((s) => {
      const next = { ...s.externalMcpBusyByKey }
      if (busy) next[key] = true
      else delete next[key]
      return { externalMcpBusyByKey: next } as Partial<T>
    })
  }

  const setHookBusy = (key: string, busy: boolean) => {
    if (busy) hookBusyKeys.add(key)
    else hookBusyKeys.delete(key)
    set((s) => {
      const next = { ...s.userHooksBusyByKey }
      if (busy) next[key] = true
      else delete next[key]
      return { userHooksBusyByKey: next } as Partial<T>
    })
  }

  const applyLocalRejections = <A extends { workspace_scope_id: WorkspaceScopeId; rel_path: string; sha256: Sha256Hex; status?: McpWorkspaceApproval['status'] }>(
    list: A[],
    rejectedMap: Map<string, Sha256Hex>,
  ): A[] =>
    list.map((item) => {
      const key = approvalKey(item.workspace_scope_id, item.rel_path)
      const rejectedSha = rejectedMap.get(key)
      if (rejectedSha && rejectedSha === item.sha256 && item.status !== 'approved') {
        return { ...item, status: 'rejected' }
      }
      if (rejectedSha && rejectedSha !== item.sha256) {
        rejectedMap.delete(key)
      }
      return item
    })

  return {
    externalMcpServers: [],
    mcpWorkspaceApprovals: [],
    externalMcpLoading: false,
    externalMcpError: null,
    externalMcpBusyByKey: {},
    mcpOAuthNoticeByServer: {},

    userHooks: [],
    hookWorkspaceApprovals: [],
    userHooksLoading: false,
    userHooksError: null,
    userHooksBusyByKey: {},

    refreshExternalMcpServers: async (workspaceScopeId = null) => {
      const client = get().client
      const key = 'mcp:list'
      const seq = bump(key)
      set({ externalMcpLoading: true, externalMcpError: null } as Partial<T>)
      try {
        const res = await client.query({
          op: 'list_external_mcp_servers',
          workspace_scope_id: workspaceScopeId ?? null,
        })
        if (!isFresh(key, seq, client)) return []
        if (res.op === 'external_mcp_server_list') {
          const approvals = applyLocalRejections(res.workspace_approvals ?? [], rejectedMcpDigests)
          set({
            externalMcpServers: res.servers,
            mcpWorkspaceApprovals: approvals,
            externalMcpLoading: false,
            externalMcpError: null,
          } as Partial<T>)
          return res.servers
        }
        set({ externalMcpLoading: false } as Partial<T>)
        return []
      } catch (err) {
        if (!isFresh(key, seq, client)) return []
        const pe = normalizeProtocolError(err)
        set({ externalMcpLoading: false, externalMcpError: pe } as Partial<T>)
        return []
      }
    },

    upsertExternalMcpServer: async (input) => {
      const busyKey = input.server_id ? `server:${input.server_id}` : 'server:__new__'
      if (mcpBusyKeys.has(busyKey)) return null
      const client = get().client
      let acquiredPrompt = false
      setMcpBusy(busyKey, true)
      try {
        const sanitizedInput: McpServerDraftInput = {
          ...input,
          display_name: input.display_name.trim(),
          endpoint_or_cmd: input.endpoint_or_cmd.trim(),
          args: input.transport_kind === 'stdio' ? (input.args ?? []) : [],
          protocol_era: input.transport_kind === 'streamable_http' ? (input.protocol_era ?? 'auto') : 'auto',
          enabled: Boolean(input.enabled),
        }
        const payload = {
          op: 'upsert_external_mcp_server' as const,
          input: sanitizedInput,
          host_approval_receipt_id: null,
        }
        const res = shouldRouteUpsertExternalMcpNative(sanitizedInput)
          ? await (() => {
              const nativeCmd = requireNativeCommand(client, 'upsert_external_mcp_server')
              get().beginNativePrompt()
              acquiredPrompt = true
              return nativeCmd(payload)
            })()
          : await client.command(payload)
        if (get().client !== client) return null
        if (res.op === 'external_mcp_server_saved') {
          bump('mcp:list')
          const saved = res.server
          set((s) => {
            const exists = s.externalMcpServers.some((x) => x.server_id === saved.server_id)
            const next = exists
              ? s.externalMcpServers.map((x) => (x.server_id === saved.server_id ? saved : x))
              : [saved, ...s.externalMcpServers]
            return { externalMcpServers: next, externalMcpError: null } as Partial<T>
          })
          return saved
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ externalMcpError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
        if (get().client === client) setMcpBusy(busyKey, false)
        else mcpBusyKeys.delete(busyKey)
      }
    },

    deleteExternalMcpServer: async (serverId) => {
      const busyKey = `server:${serverId}`
      if (mcpBusyKeys.has(busyKey)) return false
      const client = get().client
      setMcpBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'delete_external_mcp_server',
          server_id: serverId,
        })
        if (get().client !== client) return false
        if (res.op === 'external_mcp_server_deleted') {
          bump('mcp:list')
          set((s) => {
            const nextNotices = { ...s.mcpOAuthNoticeByServer }
            delete nextNotices[serverId]
            return {
              externalMcpServers: s.externalMcpServers.filter((x) => x.server_id !== serverId),
              mcpOAuthNoticeByServer: nextNotices,
            } as Partial<T>
          })
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ externalMcpError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return false
      } finally {
        if (get().client === client) setMcpBusy(busyKey, false)
        else mcpBusyKeys.delete(busyKey)
      }
    },

    startExternalMcpOAuth: async (serverId, extraScopes = []) => {
      const srv = get().externalMcpServers.find((x) => x.server_id === serverId)
      if (srv && srv.transport_kind !== 'streamable_http') {
        const notice: McpOAuthNotice = {
          tone: 'err',
          text: i18n.t('externalMcp.oauthRemoteOnly'),
          code: 'validation_failed',
        }
        set((s) => ({
          mcpOAuthNoticeByServer: { ...s.mcpOAuthNoticeByServer, [serverId]: notice },
        }) as Partial<T>)
        return null
      }
      const busyKey = `oauth:${serverId}`
      if (mcpBusyKeys.has(busyKey)) return null
      const client = get().client
      if (!client.startMcpOAuth) {
        const notice: McpOAuthNotice = {
          tone: 'err',
          text: i18n.t('externalMcp.oauthUnsupported'),
          code: 'unsupported',
        }
        set((s) => ({
          mcpOAuthNoticeByServer: { ...s.mcpOAuthNoticeByServer, [serverId]: notice },
        }) as Partial<T>)
        return null
      }
      setMcpBusy(busyKey, true)
      try {
        const outcome = await client.startMcpOAuth({ serverId, extraScopes })
        if (get().client !== client) return null
        set((s) => ({
          mcpOAuthNoticeByServer: {
            ...s.mcpOAuthNoticeByServer,
            [serverId]: { tone: 'ok', text: i18n.t('externalMcp.oauthStarted') },
          },
        }) as Partial<T>)
        await get().refreshExternalMcpServers(null)
        return outcome
      } catch (err) {
        if (get().client !== client) return null
        const pe = normalizeProtocolError(err)
        if (pe.code === 'user_cancelled') {
          const notice: McpOAuthNotice = {
            tone: 'info',
            text: i18n.t('externalMcp.oauthCancelled'),
            code: 'user_cancelled',
          }
          set((s) => ({
            mcpOAuthNoticeByServer: { ...s.mcpOAuthNoticeByServer, [serverId]: notice },
          }) as Partial<T>)
          get().pushToast({ tone: 'info', text: notice.text, code: 'user_cancelled' })
          return null
        }
        const formatted = formatProtocolErrorMessage(pe)
        const notice: McpOAuthNotice = { tone: 'err', text: formatted, code: pe.code }
        set((s) => ({
          mcpOAuthNoticeByServer: { ...s.mcpOAuthNoticeByServer, [serverId]: notice },
          externalMcpError: pe,
        }) as Partial<T>)
        get().pushToast({ tone: 'err', text: formatted, code: pe.code })
        return null
      } finally {
        if (get().client === client) setMcpBusy(busyKey, false)
        else mcpBusyKeys.delete(busyKey)
      }
    },

    revokeExternalMcpOAuth: async (serverId) => {
      const srv = get().externalMcpServers.find((x) => x.server_id === serverId)
      if (srv && srv.transport_kind !== 'streamable_http') {
        const notice: McpOAuthNotice = {
          tone: 'err',
          text: i18n.t('externalMcp.oauthRemoteOnly'),
          code: 'validation_failed',
        }
        set((s) => ({
          mcpOAuthNoticeByServer: { ...s.mcpOAuthNoticeByServer, [serverId]: notice },
        }) as Partial<T>)
        return false
      }
      const busyKey = `oauth:${serverId}`
      if (mcpBusyKeys.has(busyKey)) return false
      const client = get().client
      setMcpBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'revoke_mcp_oauth',
          server_id: serverId,
        })
        if (get().client !== client) return false
        if (res.op === 'mcp_oauth_revoked') {
          bump('mcp:list')
          set((s) => ({
            externalMcpServers: s.externalMcpServers.map((x) =>
              x.server_id === serverId
                ? {
                    ...x,
                    revocation_epoch: res.revocation_epoch,
                    oauth_status: { kind: 'revoked', revocation_epoch: res.revocation_epoch },
                  }
                : x,
            ),
            mcpOAuthNoticeByServer: {
              ...s.mcpOAuthNoticeByServer,
              [serverId]: { tone: 'info', text: i18n.t('externalMcp.oauthRevoked') },
            },
          }) as Partial<T>)
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          const formatted = formatProtocolErrorMessage(pe)
          set((s) => ({
            mcpOAuthNoticeByServer: {
              ...s.mcpOAuthNoticeByServer,
              [serverId]: { tone: 'err', text: formatted, code: pe.code },
            },
          }) as Partial<T>)
          if (pe.code !== 'user_cancelled') get().pushToast({ tone: 'err', text: formatted, code: pe.code })
        }
        return false
      } finally {
        if (get().client === client) setMcpBusy(busyKey, false)
        else mcpBusyKeys.delete(busyKey)
      }
    },

    approveWorkspaceMcpConfig: async (workspaceScopeId, relPath, expectedSha256) => {
      const key = approvalKey(workspaceScopeId, relPath)
      const busyKey = `approval:${key}`
      if (mcpBusyKeys.has(busyKey)) return null
      const client = get().client
      let acquiredPrompt = false
      setMcpBusy(busyKey, true)
      try {
        const nativeCmd = requireNativeCommand(client, 'approve_workspace_mcp_config')
        get().beginNativePrompt()
        acquiredPrompt = true
        const res = await nativeCmd({
          op: 'approve_workspace_mcp_config',
          workspace_scope_id: workspaceScopeId,
          rel_path: relPath,
          expected_sha256: expectedSha256,
          host_approval_receipt_id: null,
        })
        if (get().client !== client) return null
        if (res.op === 'workspace_mcp_config_approved') {
          bump('mcp:list')
          rejectedMcpDigests.delete(key)
          set((s) => ({
            mcpWorkspaceApprovals: s.mcpWorkspaceApprovals.map((a) =>
              approvalKey(a.workspace_scope_id, a.rel_path) === key ? res.approval : a,
            ),
          }) as Partial<T>)
          return res.approval
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ externalMcpError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
        if (get().client === client) setMcpBusy(busyKey, false)
        else mcpBusyKeys.delete(busyKey)
      }
    },

    rejectWorkspaceMcpConfig: (workspaceScopeId, relPath) => {
      const key = approvalKey(workspaceScopeId, relPath)
      const target = get().mcpWorkspaceApprovals.find(
        (a) => approvalKey(a.workspace_scope_id, a.rel_path) === key,
      )
      if (target) rejectedMcpDigests.set(key, target.sha256)
      bump('mcp:list')
      set((s) => ({
        mcpWorkspaceApprovals: s.mcpWorkspaceApprovals.map((a) =>
          approvalKey(a.workspace_scope_id, a.rel_path) === key ? { ...a, status: 'rejected' } : a,
        ),
      }) as Partial<T>)
    },

    refreshUserHooks: async (workspaceScopeId = null) => {
      const client = get().client
      const key = 'hooks:list'
      const seq = bump(key)
      set({ userHooksLoading: true, userHooksError: null } as Partial<T>)
      try {
        const res = await client.query({
          op: 'list_user_hooks',
          workspace_scope_id: workspaceScopeId ?? null,
        })
        if (!isFresh(key, seq, client)) return []
        if (res.op === 'user_hook_list') {
          const approvals = applyLocalRejections(res.workspace_approvals ?? [], rejectedHookDigests)
          set({
            userHooks: res.hooks,
            hookWorkspaceApprovals: approvals,
            userHooksLoading: false,
            userHooksError: null,
          } as Partial<T>)
          return res.hooks
        }
        set({ userHooksLoading: false } as Partial<T>)
        return []
      } catch (err) {
        if (!isFresh(key, seq, client)) return []
        const pe = normalizeProtocolError(err)
        set({ userHooksLoading: false, userHooksError: pe } as Partial<T>)
        return []
      }
    },

    upsertUserHook: async (spec) => {
      const busyKey = `hook:${spec.hook_id}`
      if (hookBusyKeys.has(busyKey)) return null
      const timeoutMs = spec.timeout_ms ?? DEFAULT_HOOK_TIMEOUT_MS
      if (!Number.isInteger(timeoutMs) || timeoutMs < MIN_HOOK_TIMEOUT_MS || timeoutMs > MAX_HOOK_TIMEOUT_MS) {
        const pe: ProtocolError = {
          code: 'validation_failed',
          message: i18n.t('userHooks.timeoutRangeError', {
            min: MIN_HOOK_TIMEOUT_MS,
            max: MAX_HOOK_TIMEOUT_MS,
          }),
          retryable: false,
          recovery_action: { kind: 'none' },
        }
        set({ userHooksError: pe } as Partial<T>)
        return null
      }
      const client = get().client
      let acquiredPrompt = false
      setHookBusy(busyKey, true)
      try {
        // Security invariant: PreToolUse hooks MUST NEVER set `run_async: true`.
        const safeSpec: UserToolHookSpec = {
          ...spec,
          hook_id: spec.hook_id.trim(),
          tool_matcher_glob: spec.tool_matcher_glob.trim(),
          path_matcher_glob: spec.path_matcher_glob?.trim() || null,
          command: spec.command.trim(),
          timeout_ms: timeoutMs,
          run_async: spec.event === 'post_tool_use' ? Boolean(spec.run_async) : false,
        }
        const payload = {
          op: 'upsert_user_hook' as const,
          spec: safeSpec,
          host_approval_receipt_id: null,
        }
        const res = shouldRouteUpsertUserHookNative(safeSpec)
          ? await (() => {
              const nativeCmd = requireNativeCommand(client, 'upsert_user_hook')
              get().beginNativePrompt()
              acquiredPrompt = true
              return nativeCmd(payload)
            })()
          : await client.command(payload)
        if (get().client !== client) return null
        if (res.op === 'user_hook_saved') {
          bump('hooks:list')
          const saved = res.spec
          set((s) => {
            const exists = s.userHooks.some((h) => h.hook_id === saved.hook_id)
            const next = exists
              ? s.userHooks.map((h) => (h.hook_id === saved.hook_id ? saved : h))
              : [saved, ...s.userHooks]
            return { userHooks: next, userHooksError: null } as Partial<T>
          })
          return saved
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ userHooksError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
        if (get().client === client) setHookBusy(busyKey, false)
        else hookBusyKeys.delete(busyKey)
      }
    },

    deleteUserHook: async (hookId) => {
      const busyKey = `hook:${hookId}`
      if (hookBusyKeys.has(busyKey)) return false
      const client = get().client
      setHookBusy(busyKey, true)
      try {
        const res = await client.command({ op: 'delete_user_hook', hook_id: hookId })
        if (get().client !== client) return false
        if (res.op === 'user_hook_deleted') {
          bump('hooks:list')
          set((s) => ({
            userHooks: s.userHooks.filter((h) => h.hook_id !== hookId),
          }) as Partial<T>)
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ userHooksError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return false
      } finally {
        if (get().client === client) setHookBusy(busyKey, false)
        else hookBusyKeys.delete(busyKey)
      }
    },

    approveWorkspaceHookConfig: async (workspaceScopeId, relPath, expectedSha256) => {
      const key = approvalKey(workspaceScopeId, relPath)
      const busyKey = `hook-approval:${key}`
      if (hookBusyKeys.has(busyKey)) return null
      const client = get().client
      let acquiredPrompt = false
      setHookBusy(busyKey, true)
      try {
        const nativeCmd = requireNativeCommand(client, 'approve_workspace_hook_config')
        get().beginNativePrompt()
        acquiredPrompt = true
        const res = await nativeCmd({
          op: 'approve_workspace_hook_config',
          workspace_scope_id: workspaceScopeId,
          rel_path: relPath,
          expected_sha256: expectedSha256,
          host_approval_receipt_id: null,
        })
        if (get().client !== client) return null
        if (res.op === 'workspace_hook_config_approved') {
          bump('hooks:list')
          rejectedHookDigests.delete(key)
          set((s) => ({
            hookWorkspaceApprovals: s.hookWorkspaceApprovals.map((a) =>
              approvalKey(a.workspace_scope_id, a.rel_path) === key ? res.approval : a,
            ),
          }) as Partial<T>)
          return res.approval
        }
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ userHooksError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return null
      } finally {
        if (acquiredPrompt) get().endNativePrompt()
        if (get().client === client) setHookBusy(busyKey, false)
        else hookBusyKeys.delete(busyKey)
      }
    },

    rejectWorkspaceHookConfig: (workspaceScopeId, relPath) => {
      const key = approvalKey(workspaceScopeId, relPath)
      const target = get().hookWorkspaceApprovals.find(
        (a) => approvalKey(a.workspace_scope_id, a.rel_path) === key,
      )
      if (target) rejectedHookDigests.set(key, target.sha256)
      bump('hooks:list')
      set((s) => ({
        hookWorkspaceApprovals: s.hookWorkspaceApprovals.map((a) =>
          approvalKey(a.workspace_scope_id, a.rel_path) === key ? { ...a, status: 'rejected' } : a,
        ),
      }) as Partial<T>)
    },

    synthesizeUserHookDraft: async (prompt, workspaceScopeId = null) => {
      const trimmed = prompt.trim()
      if (!trimmed) return null
      const busyKey = 'hook:__synth__'
      if (hookBusyKeys.has(busyKey)) return null
      const client = get().client
      setHookBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'synthesize_user_hook_draft',
          prompt: trimmed,
          workspace_scope_id: workspaceScopeId ?? null,
        })
        if (get().client !== client) return null
        if (res.op === 'user_hook_draft_synthesized') return res.result
        return null
      } catch (err) {
        if (get().client === client) {
          const pe = normalizeProtocolError(err)
          set({ userHooksError: pe } as Partial<T>)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
        }
        return null
      } finally {
        if (get().client === client) setHookBusy(busyKey, false)
        else hookBusyKeys.delete(busyKey)
      }
    },

    resetMcpHooksState: () => {
      reqSeq.clear()
      mcpBusyKeys.clear()
      hookBusyKeys.clear()
      rejectedMcpDigests.clear()
      rejectedHookDigests.clear()
      const resetPatch: Partial<McpHooksSlice> = {
        externalMcpServers: [],
        mcpWorkspaceApprovals: [],
        externalMcpLoading: false,
        externalMcpError: null,
        externalMcpBusyByKey: {},
        mcpOAuthNoticeByServer: {},
        userHooks: [],
        hookWorkspaceApprovals: [],
        userHooksLoading: false,
        userHooksError: null,
        userHooksBusyByKey: {},
      }
      set(resetPatch as Partial<T>)
    },
  }
}
