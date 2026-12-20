// Right Workbench Tabs, IDE Safe Read/Write (SHA-256 CAS), Turn Diff, Single-Hunk Revert & @diff-comment Slice.
import {
  isSafeRelativeDiffPath,
  MAX_DIFF_ANNOTATION_COMMENT_BYTES,
  MAX_DIFF_ANNOTATIONS_PER_MESSAGE,
  type DiffAnnotationRef,
  type ProtocolError,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { normalizeProtocolError } from '@/transport'
import { revokeAttachmentObjectUrls, revokeTrackedObjectUrl } from '@/lib/attachments'
import { nextW3CommandId, readW3Storage, writeW3Storage } from './storage'
import type { PendingDiffAnnotation, W3Slice, W3SliceHost, WorkbenchSlice, WorkbenchTab } from './w3Types'

const diffUtf8Encoder = new TextEncoder()

export function normalizeDiffCommentText(text: string): string {
  return text.replace(/\r\n?/g, '\n').trim()
}

export function diffCommentUtf8Bytes(text: string): number {
  return diffUtf8Encoder.encode(text).length
}

function hasIllegalDiffCommentControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a) || (code >= 0x7f && code <= 0x9f)) {
      return true
    }
  }
  return false
}

const SAFE_HUNK_ID_RE = /^[A-Za-z0-9._:-]+$/

export function validateDiffAnnotationRef(
  ref: DiffAnnotationRef,
  existingCount: number,
): { ok: true; normalized: DiffAnnotationRef } | { ok: false; errorKey: string } {
  if (existingCount >= MAX_DIFF_ANNOTATIONS_PER_MESSAGE) {
    return { ok: false, errorKey: 'diff.annotationLimitError' }
  }
  if (!isSafeRelativeDiffPath(ref.rel_path)) {
    return { ok: false, errorKey: 'diff.annotationInvalidPathError' }
  }
  if (
    !Number.isInteger(ref.start_line) ||
    !Number.isInteger(ref.end_line) ||
    ref.start_line < 1 ||
    ref.end_line < ref.start_line ||
    ref.end_line > 0xffff_ffff
  ) {
    return { ok: false, errorKey: 'diff.annotationInvalidLineError' }
  }
  const trimmed = normalizeDiffCommentText(ref.comment)
  if (trimmed.length === 0) {
    return { ok: false, errorKey: 'diff.annotationEmptyError' }
  }
  if (diffCommentUtf8Bytes(trimmed) > MAX_DIFF_ANNOTATION_COMMENT_BYTES) {
    return { ok: false, errorKey: 'diff.annotationTooLongError' }
  }
  if (hasIllegalDiffCommentControlChar(trimmed)) {
    return { ok: false, errorKey: 'diff.annotationInvalidCharsError' }
  }
  const rawHunkId = ref.hunk_id?.trim() ?? ''
  const safeHunkId =
    rawHunkId.length > 0 && diffCommentUtf8Bytes(rawHunkId) <= 128 && SAFE_HUNK_ID_RE.test(rawHunkId)
      ? rawHunkId
      : null
  return {
    ok: true,
    normalized: {
      rel_path: ref.rel_path,
      ...(safeHunkId ? { hunk_id: safeHunkId } : {}),
      side: ref.side,
      start_line: ref.start_line,
      end_line: ref.end_line,
      comment: trimmed,
    },
  }
}

export function createWorkbenchSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): WorkbenchSlice {
  let diffAnnSeq = 0
  const loadFilesSeqByKey = new Map<string, number>()
  let workbenchEpoch = 0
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
    workspaceFilesErrorByKey: {},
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
    revertingHunkBySession: {},
    pendingDiffAnnotationsBySession: {},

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
      get().onSessionDraftMutated(sessionId, 'attachments')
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
      get().onSessionDraftMutated(sessionId, 'attachments')
    },

    clearRichAttachments: (sessionId, revoke = false) => {
      if (revoke) revokeAttachmentObjectUrls(get().richAttachmentsBySession[sessionId])
      set((s) => ({ richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [] } }) as Partial<T>)
      get().onSessionDraftMutated(sessionId, 'attachments')
    },

    loadWorkspaceFiles: async (sessionId, scopeId, relDir = null) => {
      const client = get().client
      const key = `${scopeId}:${relDir ?? ''}`
      const rootKey = `${scopeId}:`
      const reqEpoch = workbenchEpoch
      const nextSeq = (loadFilesSeqByKey.get(key) ?? 0) + 1
      loadFilesSeqByKey.set(key, nextSeq)
      try {
        const res = await client.query({
          op: 'list_workspace_files',
          session_id: sessionId,
          scope_id: scopeId,
          rel_dir: relDir,
          max_entries: 500,
        })
        if (
          get().client !== client ||
          reqEpoch !== workbenchEpoch ||
          loadFilesSeqByKey.get(key) !== nextSeq
        ) {
          return []
        }
        if (res.op === 'workspace_files') {
          set((s) => {
            const nextErrors: Record<string, ProtocolError | null> = {
              ...s.workspaceFilesErrorByKey,
              [key]: null,
              [rootKey]: null,
            }
            for (const [errKey, errVal] of Object.entries(s.workspaceFilesErrorByKey)) {
              if (errKey.startsWith(rootKey) && errVal?.code === 'unauthorized') {
                nextErrors[errKey] = null
              }
            }
            return {
              workspaceFilesByKey: { ...s.workspaceFilesByKey, [key]: res.entries },
              workspaceFilesErrorByKey: nextErrors,
            } as Partial<T>
          })
          return res.entries
        }
        return []
      } catch (err) {
        if (
          get().client !== client ||
          reqEpoch !== workbenchEpoch ||
          loadFilesSeqByKey.get(key) !== nextSeq
        ) {
          return []
        }
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set((s) => ({
            workspaceFilesErrorByKey: {
              ...s.workspaceFilesErrorByKey,
              [key]: pe,
              [rootKey]: pe,
            },
          }) as Partial<T>)
          // Handled inline in IdeEditorPane with friendly 7-locale re-authorization guidance.
          return []
        }
        set((s) => ({
          workspaceFilesErrorByKey: { ...s.workspaceFilesErrorByKey, [key]: pe },
        }) as Partial<T>)
        notifyErr(pe)
        return []
      }
    },

    openWorkspaceFile: async (sessionId, scopeId, relPath, line) => {
      const client = get().client
      const reqEpoch = workbenchEpoch
      set({ ideLoadingPath: relPath } as Partial<T>)
      try {
        const res = await client.query({
          op: 'read_workspace_file',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
          max_bytes: 48 * 1024,
        })
        if (get().client !== client || reqEpoch !== workbenchEpoch) {
          return false
        }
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
        if (get().client !== client || reqEpoch !== workbenchEpoch) {
          return false
        }
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set((s) => ({
            ideLoadingPath: null,
            workspaceFilesErrorByKey: {
              ...s.workspaceFilesErrorByKey,
              [`${scopeId}:`]: pe,
            },
          }) as Partial<T>)
          return false
        }
        set({ ideLoadingPath: null } as Partial<T>)
        notifyErr(pe)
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
      const client = state.client
      const reqEpoch = workbenchEpoch
      set({ ideSavingPath: relPath } as Partial<T>)
      try {
        const res = await client.command({
          op: 'write_workspace_file',
          session_id: sessionId,
          scope_id: scopeId,
          rel_path: relPath,
          content_utf8: content,
          expected_sha256: expectedSha,
        })
        if (get().client !== client || reqEpoch !== workbenchEpoch) {
          return 'failed'
        }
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
        if (get().client !== client || reqEpoch !== workbenchEpoch) {
          return 'failed'
        }
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set((s) => ({
            ideSavingPath: null,
            workspaceFilesErrorByKey: {
              ...s.workspaceFilesErrorByKey,
              [`${scopeId}:`]: pe,
            },
          }) as Partial<T>)
          return 'failed'
        }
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
      const client = get().client
      try {
        const res = await client.query({ op: 'get_turn_diff', session_id: sessionId, turn_id: turnId })
        if (get().client !== client) return null
        if (res.op === 'turn_diff') {
          set((s) => ({ turnDiffBySession: { ...s.turnDiffBySession, [sessionId]: res.diff } }) as Partial<T>)
          return res.diff
        }
        return null
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return null
      }
    },

    revertTurnCheckpoint: async (sessionId, turnId) => {
      const client = get().client
      try {
        const res = await client.command({ op: 'revert_turn_checkpoint', session_id: sessionId, turn_id: turnId })
        if (get().client !== client) return false
        if (res.op === 'turn_checkpoint_reverted') {
          get().pushToast({ tone: 'ok', text: i18n.t('diff.revertedToast', { count: res.reverted_files.length }) })
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) notifyErr(err)
        return false
      }
    },

    revertTurnHunk: async (sessionId, turnId, relPath, hunkIndex, expectedSha256) => {
      if (get().revertingHunkBySession[sessionId]) return 'failed'
      const client = get().client
      const hunkKey = `${relPath}:${hunkIndex}`
      set((s) => ({
        revertingHunkBySession: { ...s.revertingHunkBySession, [sessionId]: hunkKey },
      }) as Partial<T>)
      try {
        const res = await client.command({
          op: 'revert_turn_hunk',
          session_id: sessionId,
          turn_id: turnId,
          rel_path: relPath,
          hunk_index: hunkIndex,
          expected_sha256: expectedSha256,
        })
        if (get().client !== client) return 'failed'
        if (res.op === 'turn_hunk_reverted') {
          await get().loadTurnDiff(sessionId, turnId)
          if (get().client !== client) return 'failed'
          get().pushToast({ tone: 'ok', text: i18n.t('diff.hunkRevertedToast', { path: relPath }) })
          return 'reverted'
        }
        return 'failed'
      } catch (err) {
        if (get().client !== client) return 'failed'
        const pe = normalizeProtocolError(err)
        if (pe.code === 'conflict') {
          get().pushToast({ tone: 'err', text: i18n.t('diff.hunkRevertConflict'), code: 'conflict' })
          await get().loadTurnDiff(sessionId, turnId)
          return 'conflict'
        }
        notifyErr(pe)
        return 'failed'
      } finally {
        if (get().client === client) {
          set((s) => ({
            revertingHunkBySession: { ...s.revertingHunkBySession, [sessionId]: null },
          }) as Partial<T>)
        }
      }
    },

    addDiffAnnotation: (sessionId, ref) => {
      const existing = get().pendingDiffAnnotationsBySession[sessionId] ?? []
      const validated = validateDiffAnnotationRef(ref, existing.length)
      if (!validated.ok) return validated
      diffAnnSeq += 1
      const item: PendingDiffAnnotation = {
        id: `dann_${Date.now()}_${diffAnnSeq}`,
        ref: validated.normalized,
      }
      set((s) => ({
        pendingDiffAnnotationsBySession: {
          ...s.pendingDiffAnnotationsBySession,
          [sessionId]: [...(s.pendingDiffAnnotationsBySession[sessionId] ?? []), item],
        },
      }) as Partial<T>)
      return { ok: true, item }
    },

    removeDiffAnnotation: (sessionId, id) => {
      set((s) => ({
        pendingDiffAnnotationsBySession: {
          ...s.pendingDiffAnnotationsBySession,
          [sessionId]: (s.pendingDiffAnnotationsBySession[sessionId] ?? []).filter((a) => a.id !== id),
        },
      }) as Partial<T>)
    },

    clearDiffAnnotations: (sessionId) => {
      set((s) => ({
        pendingDiffAnnotationsBySession: {
          ...s.pendingDiffAnnotationsBySession,
          [sessionId]: [],
        },
      }) as Partial<T>)
    },

    resetWorkbenchTransient: () => {
      workbenchEpoch += 1
      loadFilesSeqByKey.clear()
      set({
        workspaceFilesErrorByKey: {},
        revertingHunkBySession: {},
        pendingDiffAnnotationsBySession: {},
        turnDiffBySession: {},
      } as Partial<T>)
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
          if (title && existing.title !== title) {
            const nextTabs = s.workbenchTabs.map((tb) => (tb.id === existing.id ? { ...tb, title } : tb))
            writeW3Storage('workbenchTabs', nextTabs)
            writeW3Storage('activeWorkbenchTabId', existing.id)
            return { workbenchTabs: nextTabs, activeWorkbenchTabId: existing.id, sidecarOpen: true } as Partial<T>
          }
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
