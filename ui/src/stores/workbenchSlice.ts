// Right Workbench Tabs, IDE Safe Read/Write (SHA-256 CAS), Turn Diff, Reply & Attachments Slice (<= 260 lines).
import i18n from '@/i18n'
import { normalizeProtocolError } from '@/transport'
import { revokeAttachmentObjectUrls, revokeTrackedObjectUrl } from '@/lib/attachments'
import { nextW3CommandId, readW3Storage, writeW3Storage } from './storage'
import type { W3Slice, W3SliceHost, WorkbenchSlice, WorkbenchTab } from './w3Types'

export function createWorkbenchSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): WorkbenchSlice {
  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: pe.message, code: pe.code })
    return pe
  }

  return {
    turnDiffBySession: {},
    replyToBySession: {},
    richAttachmentsBySession: {},
    workspaceFilesByKey: {},
    ideOpenTabs: [],
    ideActivePath: null,
    ideContentByPath: {},
    ideDraftsByPath: {},
    ideShaByPath: {},
    ideConflictByPath: {},
    ideTruncatedByPath: {},
    ideLoadingPath: null,
    ideSavingPath: null,
    ideJumpTarget: null,
    workbenchTabs: readW3Storage<WorkbenchTab[]>('workbenchTabs', [{ id: 'wb-browser', kind: 'browser' }]),
    activeWorkbenchTabId: readW3Storage<string | null>('activeWorkbenchTabId', 'wb-browser'),

    setReplyTo: (sessionId, ref) => {
      set((s) => ({ replyToBySession: { ...s.replyToBySession, [sessionId]: ref } }) as Partial<T>)
    },

    addRichAttachments: (sessionId, items) => {
      if (items.length === 0) return
      set((s) => ({
        richAttachmentsBySession: {
          ...s.richAttachmentsBySession,
          [sessionId]: [...(s.richAttachmentsBySession[sessionId] ?? []), ...items],
        },
      }) as Partial<T>)
    },

    removeRichAttachment: (sessionId, id) => {
      const target = (get().richAttachmentsBySession[sessionId] ?? []).find((a) => a.id === id)
      if (target) revokeTrackedObjectUrl(target.previewDataUrl)
      set((s) => ({
        richAttachmentsBySession: {
          ...s.richAttachmentsBySession,
          [sessionId]: (s.richAttachmentsBySession[sessionId] ?? []).filter((a) => a.id !== id),
        },
      }) as Partial<T>)
    },

    clearRichAttachments: (sessionId, revoke = false) => {
      if (revoke) revokeAttachmentObjectUrls(get().richAttachmentsBySession[sessionId])
      set((s) => ({ richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [] } }) as Partial<T>)
    },

    loadWorkspaceFiles: async (sessionId, scopeId, relDir = null) => {
      try {
        const res = await get().client.query({
          op: 'list_workspace_files',
          session_id: sessionId,
          scope_id: scopeId,
          rel_dir: relDir,
          max_entries: 500,
        })
        if (res.op === 'workspace_files') {
          const key = `${scopeId}:${relDir ?? ''}`
          set((s) => ({ workspaceFilesByKey: { ...s.workspaceFilesByKey, [key]: res.entries } }) as Partial<T>)
          return res.entries
        }
        return []
      } catch (err) {
        notifyErr(err)
        return []
      }
    },

    openWorkspaceFile: async (sessionId, scopeId, relPath, line) => {
      set({ ideLoadingPath: relPath } as Partial<T>)
      try {
        const res = await get().client.query({
          op: 'read_workspace_file',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
          max_bytes: 48 * 1024,
        })
        if (res.op === 'workspace_file_content') {
          const file = res.file
          set((s) => ({
            ideLoadingPath: null,
            ideOpenTabs: s.ideOpenTabs.includes(file.rel_path) ? s.ideOpenTabs : [...s.ideOpenTabs, file.rel_path],
            ideActivePath: file.rel_path,
            ideContentByPath: { ...s.ideContentByPath, [file.rel_path]: file.content_utf8 },
            ideShaByPath: { ...s.ideShaByPath, [file.rel_path]: file.sha256 },
            ideTruncatedByPath: { ...s.ideTruncatedByPath, [file.rel_path]: file.truncated },
            ideConflictByPath: { ...s.ideConflictByPath, [file.rel_path]: null },
            ideJumpTarget: line
              ? { path: file.rel_path, line, nonce: Math.max(Date.now(), (s.ideJumpTarget?.nonce ?? 0) + 1) }
              : s.ideJumpTarget,
          }) as Partial<T>)
          get().openWorkbenchTab('ide')
          return true
        }
        set({ ideLoadingPath: null } as Partial<T>)
        return false
      } catch (err) {
        set({ ideLoadingPath: null } as Partial<T>)
        notifyErr(err)
        return false
      }
    },

    openVirtualPreviewFile: (virtualPath, content) => {
      set((s) => ({
        ideOpenTabs: s.ideOpenTabs.includes(virtualPath) ? s.ideOpenTabs : [...s.ideOpenTabs, virtualPath],
        ideActivePath: virtualPath,
        ideContentByPath: { ...s.ideContentByPath, [virtualPath]: content },
        ideConflictByPath: { ...s.ideConflictByPath, [virtualPath]: null },
      }) as Partial<T>)
      get().openWorkbenchTab('ide')
    },

    updateIdeDraft: (relPath, content) => {
      set((s) => ({ ideDraftsByPath: { ...s.ideDraftsByPath, [relPath]: content } }) as Partial<T>)
    },

    saveWorkspaceFile: async (sessionId, scopeId, relPath) => {
      const state = get()
      const isTruncated = Boolean(state.ideTruncatedByPath[relPath])
      const expectedSha = state.ideShaByPath[relPath] ?? null
      // Fail-closed guard (B1): never overwrite full files from truncated 48 KiB buffers or missing CAS SHA-256.
      if (isTruncated || !expectedSha) {
        get().pushToast({
          tone: 'err',
          text: i18n.t(isTruncated ? 'ide.truncatedReadonly' : 'ide.conflictNotice'),
        })
        return 'failed'
      }
      const content = state.ideDraftsByPath[relPath] ?? state.ideContentByPath[relPath] ?? ''
      set({ ideSavingPath: relPath } as Partial<T>)
      try {
        const res = await state.client.command({
          op: 'write_workspace_file',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
          content_utf8: content,
          expected_sha256: expectedSha,
        })
        if (res.op === 'workspace_file_written') {
          set((s) => {
            const nextDrafts = { ...s.ideDraftsByPath }
            delete nextDrafts[relPath]
            return {
              ideSavingPath: null,
              ideContentByPath: { ...s.ideContentByPath, [relPath]: content },
              ideDraftsByPath: nextDrafts,
              ideShaByPath: { ...s.ideShaByPath, [relPath]: res.result.sha256 },
              ideConflictByPath: { ...s.ideConflictByPath, [relPath]: null },
            } as Partial<T>
          })
          get().pushToast({ tone: 'ok', text: i18n.t('ide.savedToast', { path: relPath }) })
          return 'saved'
        }
        set({ ideSavingPath: null } as Partial<T>)
        return 'failed'
      } catch (err) {
        const pe = normalizeProtocolError(err)
        if (pe.code === 'conflict') {
          set((s) => ({
            ideSavingPath: null,
            ideConflictByPath: { ...s.ideConflictByPath, [relPath]: i18n.t('ide.conflictNotice') },
          }) as Partial<T>)
          get().pushToast({ tone: 'err', text: i18n.t('ide.conflictNotice'), code: 'conflict' })
          return 'conflict'
        }
        set({ ideSavingPath: null } as Partial<T>)
        notifyErr(pe)
        return 'failed'
      }
    },

    closeIdeTab: (relPath) => {
      set((s) => {
        const nextTabs = s.ideOpenTabs.filter((p) => p !== relPath)
        const nextActive = s.ideActivePath === relPath ? nextTabs[nextTabs.length - 1] ?? null : s.ideActivePath
        return { ideOpenTabs: nextTabs, ideActivePath: nextActive } as Partial<T>
      })
    },

    revealWorkspaceFile: async (sessionId, scopeId, relPath) => {
      const client = get().client
      if (!client.revealInFinder) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return false
      }
      try {
        await client.revealInFinder({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') {
          get().pushToast({ tone: 'info', text: i18n.t('ide.revealDemoToast', { path: relPath }) })
        }
        return true
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    openWorkspaceFileWith: async (sessionId, scopeId, relPath) => {
      const client = get().client
      if (!client.openWith) {
        get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') })
        return false
      }
      try {
        await client.openWith({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') {
          get().pushToast({ tone: 'info', text: i18n.t('ide.openWithDemoToast', { path: relPath }) })
        }
        return true
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    setIdeActivePath: (relPath) => set({ ideActivePath: relPath } as Partial<T>),

    loadTurnDiff: async (sessionId, turnId = null) => {
      try {
        const res = await get().client.query({ op: 'get_turn_diff', session_id: sessionId, turn_id: turnId })
        if (res.op === 'turn_diff') {
          set((s) => ({ turnDiffBySession: { ...s.turnDiffBySession, [sessionId]: res.diff } }) as Partial<T>)
          return res.diff
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    revertTurnCheckpoint: async (sessionId, turnId) => {
      try {
        const res = await get().client.command({ op: 'revert_turn_checkpoint', session_id: sessionId, turn_id: turnId })
        if (res.op === 'turn_checkpoint_reverted') {
          get().pushToast({ tone: 'ok', text: i18n.t('diff.revertedToast', { count: res.reverted_files.length }) })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    compactSessionContext: async (sessionId, focusHint = null) => {
      try {
        const trimmedHint = focusHint?.trim() ? focusHint.trim() : null
        const res = await get().client.command({
          op: 'compact_session_context',
          session_id: sessionId,
          ...(trimmedHint ? { focus_hint: trimmedHint } : {}),
        })
        if (res.op === 'session_context_compacted') {
          // Immediately reflect authoritative compacted usage, then trigger guarded LoadSession refresh.
          set((s) => {
            const snap = s.snapshots[sessionId]
            if (!snap) return s as Partial<T>
            return {
              snapshots: {
                ...s.snapshots,
                [sessionId]: { ...snap, context_usage: res.after },
              },
            } as Partial<T>
          })
          void get().refreshSessionSnapshot(sessionId)
          get().pushToast({
            tone: 'ok',
            text: i18n.t('chat.compactedToast', {
              before: Math.round(res.before.used_tokens / 1000),
              after: Math.round(res.after.used_tokens / 1000),
            }),
          })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    setContextPolicy: async (sessionId, autoCompactThresholdPct = null, workingBudgetTokens = null) => {
      try {
        const res = await get().client.command({
          op: 'set_context_policy',
          session_id: sessionId,
          auto_compact_threshold_pct: autoCompactThresholdPct,
          working_budget_tokens: workingBudgetTokens,
        })
        if (res.op === 'context_policy_updated') {
          set((s) => {
            const snap = s.snapshots[sessionId]
            if (!snap) return s as Partial<T>
            const prevUsage = snap.context_usage ?? { used_tokens: 0, window_tokens: 0 }
            return {
              snapshots: {
                ...s.snapshots,
                [sessionId]: {
                  ...snap,
                  context_usage: {
                    ...prevUsage,
                    auto_compact_threshold_pct: res.auto_compact_threshold_pct ?? null,
                    working_budget_tokens: res.working_budget_tokens ?? null,
                  },
                },
              },
            } as Partial<T>
          })
          return true
        }
        return false
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    handoffSession: async (sessionId, focusHint = null) => {
      try {
        const trimmedHint = focusHint?.trim() ? focusHint.trim() : null
        const res = await get().client.command({
          op: 'handoff_session',
          command_id: nextW3CommandId('handoff'),
          session_id: sessionId,
          focus_hint: trimmedHint,
        })
        if (res.op === 'session_handed_off') {
          set((s) => ({
            sessions: [res.summary, ...s.sessions.filter((x) => x.session_id !== res.summary.session_id)],
          }) as Partial<T>)
          await get().selectSession(res.summary.session_id)
          get().pushToast({ tone: 'ok', text: i18n.t('contextWindow.handoffToast', { title: res.summary.title }) })
          return res.summary
        }
        return null
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    reviewProposedPlan: async (sessionId, planId, approved, revisionNote = null) => {
      try {
        const res = await get().client.command({
          op: 'review_proposed_plan',
          session_id: sessionId,
          plan_id: planId,
          approved,
          revision_note: revisionNote,
        })
        return res.op === 'proposed_plan_reviewed'
      } catch (err) {
        notifyErr(err)
        return false
      }
    },

    openWorkbenchTab: (kind, title) => {
      set((s) => {
        const existing = kind !== 'launcher' ? s.workbenchTabs.find((tb) => tb.kind === kind) : undefined
        if (existing) {
          writeW3Storage('activeWorkbenchTabId', existing.id)
          return { activeWorkbenchTabId: existing.id, sidecarOpen: true } as Partial<T>
        }
        const activeTab = s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId)
        if (activeTab && activeTab.kind === 'launcher' && kind !== 'launcher') {
          const nextTabs = s.workbenchTabs.map((tb) => (tb.id === activeTab.id ? { ...tb, kind, title } : tb))
          writeW3Storage('workbenchTabs', nextTabs)
          writeW3Storage('activeWorkbenchTabId', activeTab.id)
          return { workbenchTabs: nextTabs, activeWorkbenchTabId: activeTab.id, sidecarOpen: true } as Partial<T>
        }
        const newTab: WorkbenchTab = { id: `wb-${kind}-${Date.now()}`, kind, title }
        const nextTabs = [...s.workbenchTabs, newTab]
        writeW3Storage('workbenchTabs', nextTabs)
        writeW3Storage('activeWorkbenchTabId', newTab.id)
        return { workbenchTabs: nextTabs, activeWorkbenchTabId: newTab.id, sidecarOpen: true } as Partial<T>
      })
    },

    activateWorkbenchTab: (id) => {
      writeW3Storage('activeWorkbenchTabId', id)
      set({ activeWorkbenchTabId: id } as Partial<T>)
    },

    closeWorkbenchTab: (id) => {
      set((s) => {
        const nextTabs = s.workbenchTabs.filter((tb) => tb.id !== id)
        const nextActive = s.activeWorkbenchTabId === id ? nextTabs[nextTabs.length - 1]?.id ?? null : s.activeWorkbenchTabId
        writeW3Storage('workbenchTabs', nextTabs)
        writeW3Storage('activeWorkbenchTabId', nextActive)
        return { workbenchTabs: nextTabs, activeWorkbenchTabId: nextActive } as Partial<T>
      })
    },

    addLauncherWorkbenchTab: () => get().openWorkbenchTab('launcher'),
  }
}
