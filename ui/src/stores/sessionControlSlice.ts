// Wave 3.2A / B5 Session Control, Workspace Binding & Desktop Event Bridge Slice (<= 380 lines).
import type {
  AutonomyTier,
  CanonicalSessionSnapshot,
  SessionId,
  SessionPermissionMode,
  SessionSummary,
  SessionTarget,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { resolveEffectiveBotRoute } from '@/lib/botReasoningPrefs'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { clearPersistedLastActiveSessionIfMatches } from '@/lib/uiLayoutPersistence'
import { toDaemonWireEffort } from '@/lib/vendorReasoning'
import { dedupeBoundWorkspaces, isTrustedDaemonWorkspace } from '@/lib/workspaceScope'
import {
  normalizeProtocolError,
  requireNativeCommand,
  shouldRoutePermissionModeNative,
  type HexClient,
} from '@/transport'
import {
  clearAllVerifiedFullTextCache,
  hasShrinkingTruncatedEntry,
  hydrateSingleAssistantFullTextEntry,
  loadFullSessionSnapshot,
  type EntryFullTextHydrationError,
  type LiveTurnLengthHint,
} from './sessionSnapshotLoader'
import { pickPreferredDefaultBot, upsertSnapshotWithLru } from './streamDeltaCoalescer'
import type { SessionControlSlice, W3Slice, W3SliceHost } from './w3Types'
import type { WorkbenchIdeExtensions } from './workbenchSlice'

/** Binds frozen R5 desktop push events (`hex://navigate`, `hex://attachments`, `hex://media-batch-started`). */
export function bindDesktopClientEventHandlers<T extends W3Slice & W3SliceHost>(
  client: HexClient,
  get: () => T,
): void {
  let lastNavigateKey = ''
  let lastNavigateAt = 0
  client.setNavigateHandler?.(async (ev) => {
    if (get().client !== client) return
    const navKey = `${ev.target_kind}:${ev.target_id}`
    const now = Date.now()
    if (navKey === lastNavigateKey && now - lastNavigateAt < 250) return
    lastNavigateKey = navKey
    lastNavigateAt = now
    if (ev.target_kind === 'session') {
      const exists = get().sessions.some((s) => s.session_id === ev.target_id)
      if (!exists) return
      get().setActiveView('chat')
      await get().selectSession(ev.target_id)
    } else if (ev.target_kind === 'needs_you') {
      get().setActiveView('needs-you')
      await get().refreshNeedsYou(null)
    }
  })

  // Frozen R5 no-duplication contract: hex://attachments is strictly for native drag-in drops.
  client.setAttachmentsHandler?.((batch) => {
    if (get().client !== client) return
    get().stageDesktopAttachmentBatch(batch)
  })

  client.setMediaBatchStartedHandler?.((ev) => {
    if (get().client !== client) return
    get().setActiveMediaBatchId(ev.batch_id)
  })
}

export function unbindDesktopClientEventHandlers(client: HexClient): void {
  client.setNavigateHandler?.(null)
  client.setAttachmentsHandler?.(null)
  client.setMediaBatchStartedHandler?.(null)
}

const PERMISSION_MODE_TO_TIER: Record<SessionPermissionMode, AutonomyTier> = {
  read_only_plan: 'l0',
  controlled_approval: 'l1',
  workspace_auto: 'l2',
  full_autonomy: 'l3',
}

const AUTONOMY_TIER_RANK: Record<AutonomyTier, number> = {
  l0: 0,
  l1: 1,
  l2: 2,
  l3: 3,
}

export function createSessionControlSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): SessionControlSlice {
  const inFlightSnapshotRefreshes = new Map<SessionId, Promise<CanonicalSessionSnapshot | null>>()
  const inFlightFullTextRetries = new Set<string>()

  const pushErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code !== 'user_cancelled') {
      get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    }
    return pe
  }

  return {
    includeArchivedSessions: false,
    loadingSessionId: null,
    hydrationErrorsBySession: {},

    setLoadingSessionId: (sessionId: SessionId | null) => {
      if (get().loadingSessionId === sessionId) return
      set({ loadingSessionId: sessionId } as Partial<T>)
    },

    setSessionHydrationErrors: (
      sessionId: SessionId,
      errors: Record<number, EntryFullTextHydrationError>,
    ) => {
      set((s) => {
        const hasErr = Object.keys(errors).length > 0
        const prev = s.hydrationErrorsBySession[sessionId]
        if (!hasErr && !prev) return {} as Partial<T>
        const next = { ...s.hydrationErrorsBySession }
        if (hasErr) next[sessionId] = errors
        else delete next[sessionId]
        return { hydrationErrorsBySession: next } as Partial<T>
      })
    },

    retryEntryFullTextHydration: async (sessionId: SessionId, seq: number) => {
      const retryKey = `${sessionId}:${seq}`
      if (inFlightFullTextRetries.has(retryKey)) return false
      const client = get().client
      const snap = get().snapshots[sessionId]
      const targetEntry = snap?.entries.find((e) => e.seq === seq)
      if (!snap || !targetEntry) return false
      inFlightFullTextRetries.add(retryKey)
      try {
        const result = await hydrateSingleAssistantFullTextEntry(
          client,
          sessionId,
          targetEntry,
          () => get().client !== client,
        )
        if (get().client !== client) return false
        if (result.error) {
          set((s) => ({
            hydrationErrorsBySession: {
              ...s.hydrationErrorsBySession,
              [sessionId]: {
                ...(s.hydrationErrorsBySession[sessionId] ?? {}),
                [seq]: result.error!,
              },
            },
          }) as Partial<T>)
          return false
        }
        set((s) => {
          const curSnap = s.snapshots[sessionId]
          const nextErrors = { ...s.hydrationErrorsBySession }
          if (nextErrors[sessionId]) {
            const nextSessionErrs = { ...nextErrors[sessionId] }
            delete nextSessionErrs[seq]
            if (Object.keys(nextSessionErrs).length > 0) nextErrors[sessionId] = nextSessionErrs
            else delete nextErrors[sessionId]
          }
          if (!curSnap) {
            return { hydrationErrorsBySession: nextErrors } as Partial<T>
          }
          const nextEntries = curSnap.entries.map((e) => (e.seq === seq ? result.entry : e))
          const nextSnap: CanonicalSessionSnapshot = { ...curSnap, entries: nextEntries }
          return {
            snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, nextSnap, [
              s.activeSessionId,
              sessionId,
              ...s.splitPaneSessionIds,
            ]),
            hydrationErrorsBySession: nextErrors,
          } as Partial<T>
        })
        return true
      } finally {
        inFlightFullTextRetries.delete(retryKey)
      }
    },

    clearInFlightSessionRefreshes: () => {
      inFlightSnapshotRefreshes.clear()
      inFlightFullTextRetries.clear()
      clearAllVerifiedFullTextCache()
      set({ loadingSessionId: null, hydrationErrorsBySession: {} } as Partial<T>)
    },

    bindDesktopClientEvents: (client: HexClient) => bindDesktopClientEventHandlers(client, get),

    unbindDesktopClientEvents: (client: HexClient) => unbindDesktopClientEventHandlers(client),

    setIncludeArchivedSessions: async (include: boolean) => {
      set({ includeArchivedSessions: include } as Partial<T>)
      try {
        const res = await get().client.query({
          op: 'list_sessions',
          search: null,
          limit: 100,
          include_archived: include,
        })
        if (res.op === 'session_list') {
          set({ sessions: res.sessions } as Partial<T>)
        }
      } catch (err) {
        pushErr(err)
      }
    },

    refreshSessionSnapshot: async (sessionId: SessionId) => {
      const existing = inFlightSnapshotRefreshes.get(sessionId)
      if (existing) return existing
      const client = get().client
      let jobRef: Promise<CanonicalSessionSnapshot | null> | null = null
      const commitSnapshot = (snap: CanonicalSessionSnapshot) => {
        set((s) => ({
          snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, snap, [s.activeSessionId, ...s.splitPaneSessionIds]),
          sessions: s.sessions.map((x) => (x.session_id === sessionId ? snap.summary : x)),
          permissionModeBySession: snap.summary.permission_mode
            ? { ...s.permissionModeBySession, [sessionId]: snap.summary.permission_mode }
            : s.permissionModeBySession,
        }) as Partial<T>)
      }
      const job = (async (): Promise<CanonicalSessionSnapshot | null> => {
        try {
          const snap = await loadFullSessionSnapshot(client, sessionId, {
            isStale: () => get().client !== client,
            onBaseSnapshot: (baseSnap) => {
              if (get().client !== client) return
              const state = get()
              const liveHints: LiveTurnLengthHint[] = []
              const mainLive = state.liveTurns[sessionId] as Partial<LiveTurnLengthHint> | undefined
              if (mainLive && typeof mainLive.turn_id === 'string' && typeof mainLive.text === 'string') {
                liveHints.push({ turn_id: mainLive.turn_id, text: mainLive.text })
              }
              const bySession = (
                state as unknown as {
                  liveTurnsBySession?: Record<string, Record<string, Partial<LiveTurnLengthHint>> | undefined>
                }
              ).liveTurnsBySession?.[sessionId]
              if (bySession) {
                for (const lt of Object.values(bySession)) {
                  if (lt && lt !== mainLive && typeof lt.turn_id === 'string' && typeof lt.text === 'string') {
                    liveHints.push({ turn_id: lt.turn_id, text: lt.text })
                  }
                }
              }
              if (hasShrinkingTruncatedEntry(baseSnap, state.snapshots[sessionId], liveHints)) {
                // Defer Phase-1 truncated prefix commit until Phase-2 full-text hydration finishes
                // (or fails cleanly) so scrollHeight never collapses mid-handoff (INV-V413-SEC4-01).
                return
              }
              commitSnapshot(baseSnap)
            },
            onHydrationErrors: (errs) => {
              if (get().client === client) get().setSessionHydrationErrors(sessionId, errs)
            },
          })
          if (get().client !== client) return null
          if (snap) {
            commitSnapshot(snap)
            return snap
          }
          return null
        } catch {
          return null
        } finally {
          if (jobRef && inFlightSnapshotRefreshes.get(sessionId) === jobRef) {
            inFlightSnapshotRefreshes.delete(sessionId)
          }
        }
      })()
      jobRef = job
      inFlightSnapshotRefreshes.set(sessionId, job)
      return job
    },

    createNewSession: async (target?: SessionTarget, workspace: WorkspaceScope = { kind: 'unbound' }, title?: string, opts?: { isInstant?: boolean }) => {
      const { client, bots, fallbackChains, backends, sessions, snapshots, boundWorkspaces, boundWorkspacesLoaded } = get()
      const trusted = boundWorkspacesLoaded
        ? isTrustedDaemonWorkspace(workspace, [], {}, boundWorkspaces)
        : isTrustedDaemonWorkspace(workspace, sessions, snapshots, boundWorkspaces)
      if (client.mode === 'tauri' && !trusted) {
        get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
        return null
      }
      const preferredBot = pickPreferredDefaultBot(bots, fallbackChains, backends)
      const resolvedTarget: SessionTarget = target ?? {
        kind: 'direct_bot',
        bot_id: preferredBot?.bot_id ?? 'bot-architect',
      }
      try {
        const res = await client.command({
          op: 'create_session',
          target: resolvedTarget,
          workspace,
          title: title ?? null,
          ...(opts?.isInstant ? { is_instant: true } : {}),
        })
        if (res.op === 'session_created') {
          const session = res.session
          const directBotId = session.target.kind === 'direct_bot' ? session.target.bot_id : null
          set((s) => {
            let initialEffort: string | null = null
            if (directBotId) {
              const targetBot = s.bots.find((b) => b.bot_id === directBotId)
              if (targetBot) {
                if (client.mode === 'tauri') {
                  const chain = s.fallbackChains.find((c) => c.chain_id === targetBot.fallback_chain_id)
                  const slot0 = chain?.slots[0]
                  if (slot0 && slot0.effort != null) {
                    const backend = s.backends.find((b) => b.backend_id === slot0.backend_id)
                    const desc = backend?.model_descriptors?.find((m) => m.id === slot0.model_id) ?? null
                    initialEffort = toDaemonWireEffort(desc, slot0.effort)
                  }
                } else {
                  initialEffort = resolveEffectiveBotRoute(targetBot, s.fallbackChains, s.backends).effort
                }
              }
            }
            return {
              sessions: [session, ...s.sessions.filter((x) => x.session_id !== session.session_id)],
              activeView: 'chat',
              composerFocusSeq: s.composerFocusSeq + 1,
              ...(initialEffort != null
                ? {
                    reasoningEffortBySession: {
                      ...s.reasoningEffortBySession,
                      [session.session_id]: initialEffort,
                    },
                  }
                : {}),
            } as unknown as Partial<T>
          })
          await get().selectSession(session.session_id)
          return session
        }
        return null
      } catch (err) {
        pushErr(err)
        return null
      }
    },

    updateSessionMeta: async (
      sessionId: SessionId,
      patch: { title?: string | null; pinned?: boolean | null; archived?: boolean | null },
    ): Promise<SessionSummary | null> => {
      try {
        const res = await get().client.command({
          op: 'update_session_meta',
          session_id: sessionId,
          title: patch.title ?? null,
          pinned: patch.pinned ?? null,
          archived: patch.archived ?? null,
        })
        if (res.op === 'session_meta_updated') {
          const updated = res.summary
          if (updated.archived) clearPersistedLastActiveSessionIfMatches(sessionId)
          set((s) => {
            const existsInSessions = s.sessions.some((x) => x.session_id === sessionId)
            const nextSessions =
              updated.archived && !s.includeArchivedSessions
                ? s.sessions.filter((x) => x.session_id !== sessionId)
                : existsInSessions
                  ? s.sessions.map((x) => (x.session_id === sessionId ? updated : x))
                  : [updated, ...s.sessions].sort((a, b) => b.updated_at_ms - a.updated_at_ms)
            const nextArchivedSessions = updated.archived
              ? [updated, ...s.archivedSessions.filter((x) => x.session_id !== sessionId)].sort(
                  (a, b) => b.updated_at_ms - a.updated_at_ms,
                )
              : s.archivedSessions.filter((x) => x.session_id !== sessionId)
            const prevSnap = s.snapshots[sessionId]
            return {
              sessions: nextSessions,
              archivedSessions: nextArchivedSessions,
              snapshots: prevSnap
                ? { ...s.snapshots, [sessionId]: { ...prevSnap, summary: updated } }
                : s.snapshots,
              pinnedSessionIds: updated.pinned
                ? s.pinnedSessionIds.includes(sessionId)
                  ? s.pinnedSessionIds
                  : [sessionId, ...s.pinnedSessionIds]
                : s.pinnedSessionIds.filter((id) => id !== sessionId),
            } as Partial<T>
          })
          return updated
        }
        return null
      } catch (err) {
        pushErr(err)
        return null
      }
    },

    setSessionPermissionMode: async (sessionId: SessionId, mode: SessionPermissionMode) => {
      const initialState = get()
      const startClient = initialState.client
      const targetTier = PERMISSION_MODE_TO_TIER[mode]
      const targetRank = AUTONOMY_TIER_RANK[targetTier]
      const currentCeiling: AutonomyTier = initialState.appSettings.default_autonomy_tier ?? 'l1'
      const ceilingRank = AUTONOMY_TIER_RANK[currentCeiling]

      // INV-V38-D09(UI): Elevating session permission above the global D2 ceiling must first raise
      // `default_autonomy_tier` via native host approval. Abort atomically if cancelled, failed, or client changed.
      if (targetRank >= 2 && targetRank > ceilingRank) {
        const updatedSettings = await get().updateAppSettings({ default_autonomy_tier: targetTier })
        if (get().client !== startClient) return false
        if (!updatedSettings || AUTONOMY_TIER_RANK[updatedSettings.default_autonomy_tier ?? 'l1'] < targetRank) {
          return false
        }
      }

      const state = get()
      if (state.client !== startClient) return false
      const client = state.client
      const currentMode: SessionPermissionMode =
        state.snapshots[sessionId]?.summary.permission_mode ??
        state.sessions.find((x) => x.session_id === sessionId)?.permission_mode ??
        state.permissionModeBySession[sessionId] ??
        'controlled_approval'
      const needsNative = shouldRoutePermissionModeNative(currentMode, mode)
      const req = {
        op: 'set_session_permission_mode' as const,
        session_id: sessionId,
        mode,
        host_approval_receipt_id: null,
      }
      if (needsNative) get().beginNativePrompt()
      try {
        // Strict single-channel fail-closed dispatch: NEVER fall back to client.command when native routing is required.
        const res = needsNative
          ? await requireNativeCommand(client, 'set_session_permission_mode')(req)
          : await client.command(req)
        if (get().client !== startClient) return false
        if (res.op === 'session_permission_mode_updated') {
          const applied = res.mode
          set((s) => {
            const prevSnap = s.snapshots[sessionId]
            return {
              permissionModeBySession: { ...s.permissionModeBySession, [sessionId]: applied },
              sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, permission_mode: applied } : x)),
              snapshots: prevSnap
                ? {
                    ...s.snapshots,
                    [sessionId]: { ...prevSnap, summary: { ...prevSnap.summary, permission_mode: applied } },
                  }
                : s.snapshots,
            } as Partial<T>
          })
          return true
        }
        return false
      } catch (err) {
        if (get().client === startClient) pushErr(err)
        return false
      } finally {
        if (needsNative) get().endNativePrompt()
      }
    },

    switchEmptySessionTarget: async (sessionId: SessionId, target: SessionTarget, title?: string) => {
      const state = get()
      const snap = state.snapshots[sessionId]
      const hasEntries = (snap?.entries.length ?? 0) > 0 || Boolean(state.liveTurns[sessionId])
      if (hasEntries) {
        return get().createNewSession(target, snap?.summary.workspace ?? { kind: 'unbound' }, title)
      }
      const curTarget = snap?.summary.target ?? state.sessions.find((s) => s.session_id === sessionId)?.target
      if (
        curTarget &&
        curTarget.kind === target.kind &&
        ((curTarget.kind === 'direct_bot' && target.kind === 'direct_bot' && curTarget.bot_id === target.bot_id) ||
          (curTarget.kind === 'group_chat' && target.kind === 'group_chat' && curTarget.group_id === target.group_id))
      ) {
        return snap?.summary ?? state.sessions.find((s) => s.session_id === sessionId) ?? null
      }
      const workspace = snap?.summary.workspace ?? { kind: 'unbound' as const }
      const prevDraft = state.draftsBySession[sessionId] ?? ''
      const prevPastedSnippets = state.pastedSnippetsBySession[sessionId] ?? []
      const prevAttachments = state.attachmentsBySession[sessionId] ?? []
      const trusted = state.boundWorkspacesLoaded
        ? isTrustedDaemonWorkspace(workspace, [], {}, state.boundWorkspaces)
        : isTrustedDaemonWorkspace(workspace, state.sessions, state.snapshots, state.boundWorkspaces)
      if (state.client.mode === 'tauri' && !trusted) {
        get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
        return null
      }
      try {
        const res = await state.client.command({
          op: 'create_session',
          target,
          workspace,
          title: title ?? null,
        })
        if (res.op === 'session_created') {
          const nextSession = res.session
          const optimisticSnap: CanonicalSessionSnapshot = {
            summary: nextSession,
            from_seq: 0,
            head_seq: 0,
            truncated: false,
            entries: [],
            active_turns: [],
            active_cua: null,
          }
          set((s) => {
            const nextDrafts = { ...s.draftsBySession }
            const nextPastedSnippets = { ...s.pastedSnippetsBySession }
            const nextAttachments = { ...s.attachmentsBySession }
            delete nextDrafts[sessionId]
            delete nextPastedSnippets[sessionId]
            delete nextAttachments[sessionId]
            nextDrafts[nextSession.session_id] = prevDraft
            nextPastedSnippets[nextSession.session_id] = prevPastedSnippets
            nextAttachments[nextSession.session_id] = prevAttachments
            const nextSnapshots = upsertSnapshotWithLru(
              s.snapshots,
              nextSession.session_id,
              optimisticSnap,
              [nextSession.session_id, ...s.splitPaneSessionIds],
            )
            const replaced = s.sessions.some((x) => x.session_id === sessionId)
              ? s.sessions.map((x) => (x.session_id === sessionId ? nextSession : x))
              : [nextSession, ...s.sessions]
            return {
              sessions: replaced,
              snapshots: nextSnapshots,
              draftsBySession: nextDrafts,
              pastedSnippetsBySession: nextPastedSnippets,
              attachmentsBySession: nextAttachments,
              activeSessionId: nextSession.session_id,
              activeView: 'chat',
              composerFocusSeq: s.composerFocusSeq + 1,
            } as unknown as Partial<T>
          })
          get().migrateSessionDraftPersistence(sessionId, nextSession.session_id, prevDraft)
          await get().selectSession(nextSession.session_id)
          return nextSession
        }
        return null
      } catch (err) {
        pushErr(err)
        return null
      }
    },

    bindWorkspace: async (sessionId: SessionId, workspace: WorkspaceScope) => {
      const { client, sessions, snapshots, boundWorkspaces, boundWorkspacesLoaded } = get()
      const trusted = boundWorkspacesLoaded
        ? isTrustedDaemonWorkspace(workspace, [], {}, boundWorkspaces)
        : isTrustedDaemonWorkspace(workspace, sessions, snapshots, boundWorkspaces)
      if (client.mode === 'tauri' && !trusted) {
        get().pushToast({ tone: 'err', text: i18n.t('chat.workspaceTauriUnsupported') })
        return
      }
      const current =
        snapshots[sessionId]?.summary.workspace ??
        sessions.find((s) => s.session_id === sessionId)?.workspace
      const op = current && current.kind !== 'unbound' ? 'switch_workspace' : 'bind_workspace'
      try {
        const res = await client.command({ op, session_id: sessionId, workspace })
        if (res.op === 'workspace_updated') {
          const nextScopeId = workspace.kind !== 'unbound' ? workspace.scope_id : null
          const scopePrefix = nextScopeId ? `${nextScopeId}:` : null
          const wasUnauthorized = Boolean(
            scopePrefix && get().workspaceFilesErrorByKey[scopePrefix]?.code === 'unauthorized',
          )
          const clearScopeErrors = (
            errors: W3Slice['workspaceFilesErrorByKey'],
          ): W3Slice['workspaceFilesErrorByKey'] => {
            if (!scopePrefix) return errors
            let changed = false
            for (const errKey of Object.keys(errors)) {
              if (errKey.startsWith(scopePrefix) && errors[errKey] != null) {
                changed = true
                break
              }
            }
            if (!changed) return errors
            const nextErrors: W3Slice['workspaceFilesErrorByKey'] = { ...errors }
            for (const errKey of Object.keys(nextErrors)) {
              if (errKey.startsWith(scopePrefix)) {
                nextErrors[errKey] = null
              }
            }
            return nextErrors
          }

          const snap = await loadFullSessionSnapshot(client, sessionId, {
            isStale: () => get().client !== client,
          })
          if (snap && get().client === client) {
            set((s) => ({
              boundWorkspaces:
                workspace.kind !== 'unbound'
                  ? dedupeBoundWorkspaces([workspace, ...s.boundWorkspaces])
                  : s.boundWorkspaces,
              snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, snap, [
                s.activeSessionId,
                sessionId,
                ...s.splitPaneSessionIds,
              ]),
              sessions: s.sessions.map((x) => (x.session_id === sessionId ? snap.summary : x)),
              worktreeReclaimNotice:
                s.worktreeReclaimNotice && s.worktreeReclaimNotice.workspaceScopeId === nextScopeId
                  ? s.worktreeReclaimNotice
                  : null,
              workspaceFilesErrorByKey: clearScopeErrors(s.workspaceFilesErrorByKey),
            }) as Partial<T>)
          } else if (scopePrefix) {
            set((s) => {
              const nextErrors = clearScopeErrors(s.workspaceFilesErrorByKey)
              return nextErrors === s.workspaceFilesErrorByKey
                ? ({} as Partial<T>)
                : ({ workspaceFilesErrorByKey: nextErrors } as Partial<T>)
            })
          }
          if (wasUnauthorized && nextScopeId && get().client === client) {
            void get().loadWorkspaceFiles(sessionId, nextScopeId, null)
          }
          if (workspace.kind === 'git_repo') {
            await get().refreshWorktrees(workspace.scope_id)
          }
          get().invalidateWorkspacePolicy(sessionId)
        }
      } catch (err) {
        pushErr(err)
      }
    },

    detachWorkspace: async (sessionId: SessionId) => {
      const state = get()
      const { client } = state
      const prevWs =
        state.snapshots[sessionId]?.summary.workspace ??
        state.sessions.find((s) => s.session_id === sessionId)?.workspace
      const prevScopeId = prevWs && prevWs.kind !== 'unbound' ? prevWs.scope_id : null
      try {
        const res = await client.command({ op: 'detach_workspace', session_id: sessionId })
        if (res.op === 'workspace_updated') {
          const snap = await loadFullSessionSnapshot(client, sessionId, {
            isStale: () => get().client !== client,
          })
          if (snap && get().client === client) {
            set((s) => ({
              snapshots: upsertSnapshotWithLru(s.snapshots, sessionId, snap, [
                s.activeSessionId,
                sessionId,
                ...s.splitPaneSessionIds,
              ]),
              sessions: s.sessions.map((x) => (x.session_id === sessionId ? snap.summary : x)),
            }) as Partial<T>)
          }
          if (prevScopeId) {
            ;(get() as T & Partial<WorkbenchIdeExtensions>).clearWorkspaceWorkbenchState?.(prevScopeId, [sessionId])
          }
          get().invalidateWorkspacePolicy(sessionId)
        }
      } catch (err) {
        pushErr(err)
      }
    },
  }
}
