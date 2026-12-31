// Projects, Authoritative NeedsYou, Look-Around & Bot Settings Slice (<= 240 lines).
import type { Bot, NeedsYouDecision, ToolReceiptSummary } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeOptionalNote,
  normalizeProtocolError,
  ProtocolErrorException,
  requireNativeCommand,
  shouldRouteToolApprovalNative,
  type HexClient,
} from '@/transport'
import type { ProjectsNeedsYouSlice, W3Slice, W3SliceHost } from './w3Types'

export function createProjectsNeedsYouSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ProjectsNeedsYouSlice {
  const demoUnboundScopesByClient = new WeakMap<HexClient, Set<string>>()
  const getDemoUnboundSet = (client: HexClient): Set<string> => {
    let setForClient = demoUnboundScopesByClient.get(client)
    if (!setForClient) {
      setForClient = new Set<string>()
      demoUnboundScopesByClient.set(client, setForClient)
    }
    return setForClient
  }

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  return {
    projects: [],
    needsYouEntries: [],
    lookAroundSuggestions: [],
    lookAroundErrorByBot: {},
    resolvingNeedsYouId: null,
    resolvingToolApprovalId: null,

    refreshProjects: async () => {
      const client = get().client
      try {
        const res = await client.query({ op: 'list_projects', include_archived: false })
        if (get().client !== client) return
        if (res.op === 'project_list') {
          const demoUnbound = client.mode === 'demo' ? demoUnboundScopesByClient.get(client) : undefined
          const filtered =
            demoUnbound && demoUnbound.size > 0
              ? res.projects.filter(
                  (p) => p.workspace.kind === 'unbound' || !demoUnbound.has(p.workspace.scope_id),
                )
              : res.projects
          set({ projects: filtered } as Partial<T>)
        }
      } catch (err) {
        if (get().client === client) notifyErr(err)
      }
    },

    addProject: async (workspace, opts = {}) => {
      const client = get().client
      try {
        const res = await client.command({
          op: 'add_project',
          workspace,
          display_name: opts.display_name ?? null,
          default_bot_id: opts.default_bot_id ?? null,
          rules_markdown: opts.rules_markdown ?? null,
          pinned: Boolean(opts.pinned),
        })
        if (res.op === 'project_added') {
          if (client.mode === 'demo' && workspace.kind !== 'unbound') {
            demoUnboundScopesByClient.get(client)?.delete(workspace.scope_id)
          }
          set((s) => ({
            projects: [res.project, ...s.projects.filter((p) => p.project_id !== res.project.project_id)],
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('projects.addedToast', { name: res.project.display_name }) })
          return res.project
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    updateProject: async (projectId, expectedRev, patch) => {
      try {
        const res = await get().client.command({
          op: 'update_project',
          project_id: projectId,
          expected_rev: expectedRev,
          display_name: patch.display_name ?? null,
          default_bot_id: patch.default_bot_id ?? null,
          rules_markdown: patch.rules_markdown ?? null,
          pinned: patch.pinned ?? null,
          archived: patch.archived ?? null,
        })
        if (res.op === 'project_updated') {
          set((s) => ({
            projects: s.projects.map((p) => (p.project_id === res.project.project_id ? res.project : p)),
          }) as Partial<T>)
          return res.project
        }
        return null
      } catch (err) {
        const pe = notifyErr(err)
        if (pe.code === 'not_found') {
          set((s) => ({
            projects: s.projects.filter((p) => p.project_id !== projectId),
            ...(s.editingProjectId === projectId ? { editingProjectId: null } : {}),
          }) as Partial<T>)
          void get().refreshProjects()
        } else if (pe.code === 'conflict') {
          void get().refreshProjects()
        }
        return null
      }
    },

    removeProject: async (projectId, expectedRev) => {
      try {
        // #232: RemoveProject removes only the bookmark and NEVER auto-triggers UnbindWorkspace.
        const res = await get().client.command({ op: 'remove_project', project_id: projectId, expected_rev: expectedRev })
        if (res.op === 'project_removed') {
          set((s) => ({
            projects: s.projects.filter((p) => p.project_id !== projectId),
            ...(s.editingProjectId === projectId ? { editingProjectId: null } : {}),
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('projects.removedToast') })
          return true
        }
        return false
      } catch (err) {
        const pe = notifyErr(err)
        if (pe.code === 'not_found') {
          set((s) => ({
            projects: s.projects.filter((p) => p.project_id !== projectId),
            ...(s.editingProjectId === projectId ? { editingProjectId: null } : {}),
          }) as Partial<T>)
          void get().refreshProjects()
        } else if (pe.code === 'conflict') {
          void get().refreshProjects()
        }
        return false
      }
    },

    onWorkspaceUnbound: (workspaceScopeId) => {
      const client = get().client
      if (client.mode === 'demo') {
        getDemoUnboundSet(client).add(workspaceScopeId)
      }
      set((s) => {
        const removedProjectIds = new Set(
          s.projects
            .filter((p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === workspaceScopeId)
            .map((p) => p.project_id),
        )
        const nextProjects =
          removedProjectIds.size > 0
            ? s.projects.filter((p) => !removedProjectIds.has(p.project_id))
            : s.projects
        const botsChanged = s.bots.some((b) => b.default_workspace_id === workspaceScopeId)
        const nextBots = botsChanged
          ? s.bots.map((b) =>
              b.default_workspace_id === workspaceScopeId ? { ...b, default_workspace_id: null } : b,
            )
          : s.bots
        const nextSuggestions = s.lookAroundSuggestions.filter(
          (item) => item.workspace_scope_id !== workspaceScopeId,
        )
        const patch: Record<string, unknown> = {
          projects: nextProjects,
          bots: nextBots,
          lookAroundSuggestions: nextSuggestions,
        }
        if (s.sidebarProjectFilterScopeId === workspaceScopeId) {
          patch.sidebarProjectFilterScopeId = null
        }
        if (s.editingProjectId && removedProjectIds.has(s.editingProjectId)) {
          patch.editingProjectId = null
        }
        const ext = s as T & { worktreesByScope?: Record<string, unknown> }
        if (ext.worktreesByScope && workspaceScopeId in ext.worktreesByScope) {
          const nextWorktrees = { ...ext.worktreesByScope }
          delete nextWorktrees[workspaceScopeId]
          patch.worktreesByScope = nextWorktrees
        }
        return patch as Partial<T>
      })
      void get().refreshProjects()
      void get().refreshNeedsYou(null)
    },

    refreshNeedsYou: async (workspaceScopeId = null) => {
      try {
        const res = await get().client.query({
          op: 'list_needs_you',
          workspace_scope_id: workspaceScopeId,
          include_resolved: false,
        })
        if (res.op === 'needs_you_list') set({ needsYouEntries: res.entries } as Partial<T>)
      } catch (err) {
        notifyErr(err)
      }
    },

    resolveNeedsYou: async (entry, decision, note = null) => {
      const client = get().client
      set({ resolvingNeedsYouId: entry.item_id } as Partial<T>)
      try {
        // B4 fail-closed: ToolApproval entries MUST go exclusively via ResolveToolApproval, NEVER ResolveNeedsYou.
        const liveEntry = get().needsYouEntries.find((e) => e.item_id === entry.item_id) ?? entry
        if (entry.detail.kind === 'tool_approval' || liveEntry.detail.kind === 'tool_approval') {
          throw new ProtocolErrorException({
            code: 'unauthorized',
            message: 'ToolApproval entries must be resolved via ResolveToolApproval, not ResolveNeedsYou',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        // 233 e2644: empty/whitespace note -> null; non-empty preserved verbatim;
        // ConfirmRecovery.new_command_id MUST be null; host_approval_receipt_id MUST be null.
        const normalizedNote = note !== null && note.trim().length > 0 ? note : null
        const normalizedDecision: NeedsYouDecision =
          decision.kind === 'confirm_recovery' ? { ...decision, new_command_id: null } : decision
        const req = {
          op: 'resolve_needs_you' as const,
          item_id: entry.item_id,
          decision: normalizedDecision,
          note: normalizedNote,
          host_approval_receipt_id: null,
        }
        const needsNative = Boolean(entry.requires_host_approval_receipt || liveEntry.requires_host_approval_receipt)
        if (needsNative) get().beginNativePrompt()
        let res
        try {
          res = needsNative
            ? await requireNativeCommand(client, 'resolve_needs_you')(req)
            : await client.command(req)
        } finally {
          if (needsNative) get().endNativePrompt()
        }
        if (get().client !== client) {
          set({ resolvingNeedsYouId: null } as Partial<T>)
          return 'failed'
        }
        set({ resolvingNeedsYouId: null } as Partial<T>)
        if (res.op === 'needs_you_resolved') {
          const targetSid =
            entry.detail.kind === 'recovery_checkpoint'
              ? entry.detail.entry.session_id
              : liveEntry.detail.kind === 'recovery_checkpoint'
                ? liveEntry.detail.entry.session_id
                : null
          set((s) => {
            const patch: Record<string, unknown> = {
              needsYouEntries: s.needsYouEntries.filter((e) => e.item_id !== entry.item_id),
            }
            if (targetSid) {
              const rawErrors = (
                s as unknown as {
                  sessionErrors?: Record<string, { error?: { code?: string | null } } | null | undefined>
                }
              ).sessionErrors
              if (rawErrors && rawErrors[targetSid]?.error?.code === 'unknown_side_effect_in_flight') {
                const nextErrors = { ...rawErrors }
                delete nextErrors[targetSid]
                patch.sessionErrors = nextErrors
              }
            }
            return patch as Partial<T>
          })
          if (targetSid) {
            const host = get() as unknown as {
              refreshRecoveryCheckpoints?: (includeTerminal?: boolean) => Promise<unknown>
            }
            if (typeof host.refreshRecoveryCheckpoints === 'function') {
              void host.refreshRecoveryCheckpoints(false)
            }
            if (get().snapshots[targetSid]) {
              void get().refreshSessionSnapshot(targetSid)
            }
          }
          get().pushToast({ tone: 'ok', text: i18n.t('needsYou.resolvedToast') })
          return 'resolved'
        }
        return 'failed'
      } catch (err) {
        set({ resolvingNeedsYouId: null } as Partial<T>)
        const pe = notifyErr(err)
        if (['conflict', 'not_found', 'stale_attempt_epoch', 'unauthorized'].includes(pe.code)) {
          void get().refreshNeedsYou(null)
          if (entry?.detail.kind === 'recovery_checkpoint') {
            const host = get() as unknown as {
              refreshRecoveryCheckpoints?: (includeTerminal?: boolean) => Promise<unknown>
            }
            void host.refreshRecoveryCheckpoints?.(false)
          }
        }
        return pe.code === 'user_cancelled' ? 'cancelled' : 'failed'
      }
    },

    resolveToolApproval: async ({
      sessionId,
      approvalId,
      resolution,
      requiresHostReceipt,
      entryRequiresHostReceipt = false,
      note = null,
    }) => {
      const client = get().client
      set({ resolvingToolApprovalId: approvalId } as Partial<T>)
      try {
        const req = {
          op: 'resolve_tool_approval' as const,
          session_id: sessionId,
          approval_id: approvalId,
          resolution,
          note: normalizeOptionalNote(note),
          host_approval_receipt_id: null,
        }
        const matchingEntry = get().needsYouEntries.find(
          (e) => e.detail.kind === 'tool_approval' && e.detail.approval_id === approvalId,
        )
        const needsNative = shouldRouteToolApprovalNative(
          resolution,
          Boolean(entryRequiresHostReceipt || matchingEntry?.requires_host_approval_receipt),
          Boolean(
            requiresHostReceipt ||
              (matchingEntry?.detail.kind === 'tool_approval' && matchingEntry.detail.requires_host_approval_receipt),
          ),
        )
        // Strict single-channel fail-closed dispatch: NEVER fall back to client.command when native routing is required.
        if (needsNative) get().beginNativePrompt()
        let res
        try {
          res = needsNative
            ? await requireNativeCommand(client, 'resolve_tool_approval')(req)
            : await client.command(req)
        } finally {
          if (needsNative) get().endNativePrompt()
        }
        set({ resolvingToolApprovalId: null } as Partial<T>)
        if (res.op === 'tool_approval_resolved') {
          set((s) => {
            const nextNeedsYou = s.needsYouEntries.filter(
              (e) => !(e.detail.kind === 'tool_approval' && e.detail.approval_id === approvalId),
            )
            type LiveTurnWithReceipts = { turn_id?: string; tool_receipts: ToolReceiptSummary[] }
            const ext = s as unknown as {
              liveTurns?: Record<string, LiveTurnWithReceipts | undefined>
              liveTurnsBySession?: Record<string, Record<string, LiveTurnWithReceipts | undefined> | undefined>
            }
            const updateReceipts = (receipts: ToolReceiptSummary[]) => {
              let changed = false
              const next = receipts.map((receipt) => {
                if (
                  receipt.payload?.kind === 'approval' &&
                  receipt.payload.approval_id === approvalId
                ) {
                  changed = true
                  return {
                    ...receipt,
                    status: resolution === 'rejected' ? ('failed' as const) : ('running' as const),
                    payload: { ...receipt.payload, resolution },
                  }
                }
                return receipt
              })
              return { changed, next }
            }

            const liveTurns = ext.liveTurns
            const liveTurnsBySession = ext.liveTurnsBySession
            const live = liveTurns?.[sessionId]
            const sessTurnsMap = liveTurnsBySession?.[sessionId]

            let nextLiveTurns = liveTurns
            let nextLiveTurnsBySession = liveTurnsBySession

            if (live) {
              const { changed, next } = updateReceipts(live.tool_receipts)
              if (changed) {
                const updatedLive = { ...live, tool_receipts: next }
                nextLiveTurns = { ...liveTurns, [sessionId]: updatedLive }
                if (live.turn_id && sessTurnsMap?.[live.turn_id]) {
                  nextLiveTurnsBySession = {
                    ...liveTurnsBySession,
                    [sessionId]: { ...sessTurnsMap, [live.turn_id]: updatedLive },
                  }
                }
              }
            }

            if (sessTurnsMap) {
              let mapChanged = false
              const baseSessMap = nextLiveTurnsBySession?.[sessionId] ?? sessTurnsMap
              const nextSessMap: Record<string, LiveTurnWithReceipts | undefined> = { ...baseSessMap }
              for (const [tid, slot] of Object.entries(baseSessMap)) {
                if (!slot) continue
                const { changed, next } = updateReceipts(slot.tool_receipts)
                if (changed) {
                  const updatedSlot = { ...slot, tool_receipts: next }
                  nextSessMap[tid] = updatedSlot
                  mapChanged = true
                  if (live && live.turn_id === tid && nextLiveTurns === liveTurns) {
                    nextLiveTurns = { ...liveTurns, [sessionId]: updatedSlot }
                  }
                }
              }
              if (mapChanged) {
                nextLiveTurnsBySession = {
                  ...(nextLiveTurnsBySession ?? liveTurnsBySession),
                  [sessionId]: nextSessMap,
                }
              }
            }

            const patch: Record<string, unknown> = { needsYouEntries: nextNeedsYou }
            if (nextLiveTurns !== liveTurns) patch.liveTurns = nextLiveTurns
            if (nextLiveTurnsBySession !== liveTurnsBySession) {
              patch.liveTurnsBySession = nextLiveTurnsBySession
            }
            return patch as Partial<T>
          })
          if (resolution !== 'rejected') {
            const st = get()
            const ws = st.snapshots[sessionId]?.summary.workspace ?? st.sessions.find((x) => x.session_id === sessionId)?.workspace
            if (ws && ws.kind !== 'unbound') st.bumpWorkspaceTreeVersion(ws.scope_id)
          }
          void get().refreshSessionSnapshot(sessionId)
          get().pushToast({ tone: 'ok', text: i18n.t('needsYou.resolvedToast') })
          return 'resolved'
        }
        return 'failed'
      } catch (err) {
        set({ resolvingToolApprovalId: null } as Partial<T>)
        const pe = notifyErr(err)
        if (
          pe.code === 'unauthorized' ||
          pe.code === 'not_found' ||
          pe.code === 'stale_attempt_epoch' ||
          pe.code === 'conflict'
        ) {
          void get().refreshNeedsYou(null)
          void get().refreshSessionSnapshot(sessionId)
        }
        return pe.code === 'user_cancelled' ? 'cancelled' : 'failed'
      }
    },

    refreshLookAroundSuggestions: async (botId = null) => {
      try {
        const res = await get().client.query({
          op: 'list_look_around_suggestions',
          bot_id: botId,
          include_resolved: false,
        })
        if (res.op === 'look_around_suggestion_list') set({ lookAroundSuggestions: res.suggestions } as Partial<T>)
      } catch (err) {
        notifyErr(err)
      }
    },

    updateLookAroundConfig: async (botId, config) => {
      set((s) => ({
        lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: null },
      }) as Partial<T>)
      try {
        const res = await get().client.command({ op: 'update_look_around_config', bot_id: botId, config })
        if (res.op === 'look_around_config_updated') {
          set((s) => ({
            bots: s.bots.map((b) => (b.bot_id === botId ? { ...b, look_around: res.config } : b)),
            lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: null },
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('bots.lookAroundSaved') })
          return true
        }
        return false
      } catch (err) {
        const pe = notifyErr(err)
        if (pe.code !== 'user_cancelled') {
          set((s) => ({
            lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: formatProtocolErrorMessage(pe) },
          }) as Partial<T>)
        }
        return false
      }
    },

    triggerLookAround: async (botId, workspaceScopeId = null) => {
      set((s) => ({
        lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: null },
      }) as Partial<T>)
      try {
        const res = await get().client.command({
          op: 'trigger_look_around',
          bot_id: botId,
          workspace_scope_id: workspaceScopeId,
        })
        if (res.op === 'look_around_triggered') {
          set((s) => ({
            lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: null },
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('bots.lookAroundTriggered') })
          await get().refreshLookAroundSuggestions(botId)
          return true
        }
        return false
      } catch (err) {
        const pe = notifyErr(err)
        if (pe.code !== 'user_cancelled') {
          set((s) => ({
            lookAroundErrorByBot: { ...s.lookAroundErrorByBot, [botId]: formatProtocolErrorMessage(pe) },
          }) as Partial<T>)
        }
        return false
      }
    },

    dispatchLookAroundSuggestion: async (suggestionId, targetSessionId = null) => {
      try {
        const res = await get().client.command({
          op: 'dispatch_look_around_suggestion',
          suggestion_id: suggestionId,
          target_session_id: targetSessionId,
        })
        if (res.op === 'look_around_suggestion_dispatched') {
          set((s) => ({
            lookAroundSuggestions: s.lookAroundSuggestions.filter((x) => x.suggestion_id !== suggestionId),
          }) as Partial<T>)
          get().pushToast({ tone: 'ok', text: i18n.t('needsYou.dispatchedToast') })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    updateBotSettings: async (bot, patch) => {
      const client = get().client
      const buildReq = (fallbackChainId: Bot['fallback_chain_id']): Parameters<HexClient['command']>[0] => ({
        op: 'upsert_bot',
        bot_id: bot.bot_id,
        display_name: patch.display_name ?? bot.display_name,
        color_token: bot.color_token,
        soul_markdown: patch.soul_markdown ?? bot.soul.markdown,
        fallback_chain_id: fallbackChainId,
        tool_permissions: patch.tool_permissions ?? bot.tool_permissions,
        ...(patch.default_workspace_id_changed ? { default_workspace_id: patch.default_workspace_id ?? null } : {}),
        ...(patch.capability_overrides !== undefined ? { capability_overrides: patch.capability_overrides } : {}),
        ...(patch.look_around !== undefined ? { look_around: patch.look_around } : {}),
      })
      try {
        // #232 e2697: ONLY include `default_workspace_id` if explicitly changed; omit when untouched.
        const res = await client.command(buildReq(bot.fallback_chain_id))
        if (res.op === 'bot_saved') {
          set((s) => ({ bots: s.bots.map((b) => (b.bot_id === res.bot.bot_id ? res.bot : b)) }) as Partial<T>)
          return res.bot
        }
        return null
      } catch (err) {
        const pe = normalizeProtocolError(err)
        // INV-V44-06: Self-heal legacy bots that share another bot's `shared: false` private chain
        // by auto-cloning a dedicated private chain on `conflict` and retrying `upsert_bot` cleanly.
        if (pe.code === 'conflict') {
          const currentChain = get().fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)
          if (currentChain && !currentChain.shared) {
            try {
              const cloneRes = await client.command({
                op: 'upsert_fallback_chain',
                chain_id: null,
                name: `${bot.display_name} (${i18n.t('bots.privateChainSuffix')})`,
                shared: false,
                slots: currentChain.slots,
              })
              if (cloneRes.op === 'fallback_chain_saved') {
                const cloned = cloneRes.chain
                set((s) => ({
                  fallbackChains: [...s.fallbackChains.filter((c) => c.chain_id !== cloned.chain_id), cloned],
                }) as Partial<T>)
                const retryRes = await client.command(buildReq(cloned.chain_id))
                if (retryRes.op === 'bot_saved') {
                  set((s) => ({
                    bots: s.bots.map((b) => (b.bot_id === retryRes.bot.bot_id ? retryRes.bot : b)),
                  }) as Partial<T>)
                  return retryRes.bot
                }
              }
            } catch (retryErr) {
              notifyErr(retryErr)
              return null
            }
          }
        }
        notifyErr(err)
        return null
      }
    },
  }
}
