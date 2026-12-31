// Right Workbench Tabs, 2 MiB Chunked IDE Safe Read/Write (SHA-256 CAS, INV-ADE-26/27),
// Turn Diff, Single-Hunk Revert & @diff-comment Slice (<= 580L).
import {
  isSafeRelativeDiffPath,
  MAX_CHUNKED_FILE_BYTES,
  MAX_DIFF_ANNOTATION_COMMENT_BYTES,
  MAX_DIFF_ANNOTATIONS_PER_MESSAGE,
  type DiffAnnotationRef,
  type ProtocolError,
  type SessionId,
  type SessionPermissionMode,
  type Sha256Hex,
  type TurnDiffSnapshot,
  type TurnId,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, readWorkspaceFileChunked, writeWorkspaceFileChunked } from '@/transport/client'
import { revokeAttachmentObjectUrls, revokeTrackedObjectUrl } from '@/lib/attachments'
import { nextW3CommandId, readW3Storage, writeW3Storage } from './storage'
import { upsertRecordWithLru, upsertSnapshotWithLru } from './streamDeltaCoalescer'
import type { PendingDiffAnnotation, W3Slice, W3SliceHost, WorkbenchSlice, WorkbenchTab } from './w3Types'

export { readWorkspaceFileChunked, writeWorkspaceFileChunked }

const utf8Encoder = new TextEncoder()
const LEGACY_SINGLE_FRAME_MAX_BYTES = 48 * 1024
const SAFE_HUNK_ID_RE = /^[^\p{Cc}\p{Cf}\p{Cs}\p{Z}\s\\<>"'`[\]{}|;$&*?!]+$/u
export const MAX_WORKSPACE_FILES_CACHE_KEYS = 64 as const
export const MAX_TURN_DIFF_SESSIONS = 3 as const

export interface LoadTurnDiffOptions {
  silent?: boolean
}

export interface WorkbenchIdeExtensions {
  ideByteLengthByPath: Record<string, number>
  ideCandidateBackupByPath: Record<string, string | null>
  ideFileErrorByPath: Record<string, string | null>
  openWorkspaceFileChunked: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string, line?: number) => Promise<boolean>
  saveWorkspaceFileChunked: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<'saved' | 'conflict' | 'failed'>
  reloadWorkspaceFilePreservingCandidate: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<boolean>
  restoreIdeCandidate: (relPath: string) => void
  dismissIdeCandidateBackup: (relPath: string) => void
  forceReapplyIdeCandidate: (sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string) => Promise<'saved' | 'conflict' | 'failed'>
  clearWorkspaceWorkbenchState: (scopeId: WorkspaceScopeId, affectedSessionIds?: readonly SessionId[]) => void
  loadTurnDiff: (sessionId: SessionId, turnId?: TurnId | null, opts?: LoadTurnDiffOptions) => Promise<TurnDiffSnapshot | null>
  invalidateTurnDiff: (sessionId: SessionId) => void
}

export const normalizeDiffCommentText = (text: string): string => text.replace(/\r\n?/g, '\n').trim()
export const diffCommentUtf8Bytes = (text: string): number => utf8Encoder.encode(text).length

function hasIllegalDiffCommentControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a) || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

export function validateDiffAnnotationRef(
  ref: DiffAnnotationRef,
  existingCount: number,
): { ok: true; normalized: DiffAnnotationRef } | { ok: false; errorKey: string } {
  if (existingCount >= MAX_DIFF_ANNOTATIONS_PER_MESSAGE) return { ok: false, errorKey: 'diff.annotationLimitError' }
  if (!isSafeRelativeDiffPath(ref.rel_path)) return { ok: false, errorKey: 'diff.annotationInvalidPathError' }
  if (!Number.isInteger(ref.start_line) || !Number.isInteger(ref.end_line) || ref.start_line < 1 || ref.end_line < ref.start_line || ref.end_line > 0xffff_ffff) {
    return { ok: false, errorKey: 'diff.annotationInvalidLineError' }
  }
  const trimmed = normalizeDiffCommentText(ref.comment)
  if (trimmed.length === 0) return { ok: false, errorKey: 'diff.annotationEmptyError' }
  if (diffCommentUtf8Bytes(trimmed) > MAX_DIFF_ANNOTATION_COMMENT_BYTES) return { ok: false, errorKey: 'diff.annotationTooLongError' }
  if (hasIllegalDiffCommentControlChar(trimmed)) return { ok: false, errorKey: 'diff.annotationInvalidCharsError' }
  const rawHunkId = ref.hunk_id ?? ''
  const safeHunkId = rawHunkId.length > 0 && diffCommentUtf8Bytes(rawHunkId) <= 128 && SAFE_HUNK_ID_RE.test(rawHunkId) ? rawHunkId : null
  return {
    ok: true,
    normalized: { rel_path: ref.rel_path, ...(safeHunkId ? { hunk_id: safeHunkId } : {}), side: ref.side, start_line: ref.start_line, end_line: ref.end_line, comment: trimmed },
  }
}

export function createWorkbenchSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): Omit<WorkbenchSlice, 'loadTurnDiff'> & WorkbenchIdeExtensions {
  const getExt = () => get() as T & WorkbenchIdeExtensions
  const setExt = (p: Partial<WorkbenchSlice & WorkbenchIdeExtensions> | ((s: T & WorkbenchIdeExtensions) => Partial<WorkbenchSlice & WorkbenchIdeExtensions>)) =>
    set(typeof p === 'function' ? (s) => p(s as T & WorkbenchIdeExtensions) as Partial<T> : (p as Partial<T>))
  let diffAnnSeq = 0
  let openFileSeq = 0
  let inspectUnknownSeq = 0
  const loadFilesSeqByKey = new Map<string, number>()
  const loadTurnDiffSeqBySession = new Map<SessionId, number>()
  const inFlightSaves = new Set<string>()
  let workbenchEpoch = 0

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  const performOpenWorkspaceFile = async (
    sessionId: SessionId, scopeId: WorkspaceScopeId, relPath: string, line: number | undefined, forceChunked: boolean,
  ): Promise<boolean> => {
    const client = get().client
    const reqEpoch = workbenchEpoch
    const startActiveSession = get().activeSessionId
    openFileSeq += 1
    const seq = openFileSeq
    const isStillValid = () =>
      get().client === client && reqEpoch === workbenchEpoch && seq === openFileSeq &&
      (startActiveSession !== sessionId || get().activeSessionId === sessionId)

    setExt((s) => ({ ideLoadingPath: relPath, ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: null } }))

    const applyLoaded = (contentUtf8: string, sha256: Sha256Hex, byteLength: number, truncated: boolean) => {
      setExt((s) => ({
        ideLoadingPath: null,
        ideOpenTabs: s.ideOpenTabs.includes(relPath) ? s.ideOpenTabs : [...s.ideOpenTabs, relPath],
        ideActivePath: relPath,
        ideContentByPath: { ...s.ideContentByPath, [relPath]: contentUtf8 },
        ideShaByPath: { ...s.ideShaByPath, [relPath]: sha256 },
        ideByteLengthByPath: { ...s.ideByteLengthByPath, [relPath]: byteLength },
        ideTruncatedByPath: { ...s.ideTruncatedByPath, [relPath]: truncated },
        ideConflictByPath: { ...s.ideConflictByPath, [relPath]: null },
        ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: null },
        ideJumpTarget: line ? { path: relPath, line, nonce: Math.max(Date.now(), (s.ideJumpTarget?.nonce ?? 0) + 1) } : s.ideJumpTarget,
      }))
      ;(get() as T & { clearIdeCheckoutWarning?: (p: string) => void }).clearIdeCheckoutWarning?.(relPath)
      get().openWorkbenchTab('ide')
    }

    try {
      const parentDir = relPath.includes('/') ? relPath.slice(0, relPath.lastIndexOf('/')) : ''
      const filesMap = get().workspaceFilesByKey
      const cachedEntry = (filesMap[`${scopeId}:${parentDir}`] ?? []).find((e) => e.rel_path === relPath)
        ?? (parentDir ? (filesMap[`${scopeId}:`] ?? []).find((e) => e.rel_path === relPath) : undefined)
      const knownLarge = cachedEntry?.size_bytes != null && cachedEntry.size_bytes > LEGACY_SINGLE_FRAME_MAX_BYTES
      if (!forceChunked && !knownLarge) {
        try {
          const res = await client.query({ op: 'read_workspace_file', session_id: sessionId, scope_id: scopeId, rel_path: relPath, max_bytes: LEGACY_SINGLE_FRAME_MAX_BYTES })
          if (!isStillValid()) return false
          if (res.op === 'workspace_file_content') {
            if (!res.file.truncated) {
              applyLoaded(res.file.content_utf8, res.file.sha256, utf8Encoder.encode(res.file.content_utf8).byteLength, false)
              return true
            }
            if (res.file.size_bytes > MAX_CHUNKED_FILE_BYTES) {
              const msg = i18n.t('ide.fileTooLarge')
              setExt((s) => ({
                ideLoadingPath: null,
                ideOpenTabs: s.ideOpenTabs.includes(relPath) ? s.ideOpenTabs : [...s.ideOpenTabs, relPath],
                ideActivePath: relPath,
                ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: msg },
              }))
              get().pushToast({ tone: 'err', text: msg, code: 'validation_failed' })
              return false
            }
          }
        } catch (legacyErr) {
          if (!isStillValid()) return false
          if (normalizeProtocolError(legacyErr).code !== 'validation_failed') throw legacyErr
        }
      }

      const chunked = await readWorkspaceFileChunked(client, sessionId, scopeId, relPath, isStillValid, {
        fileTooLarge: i18n.t('ide.fileTooLarge'),
        conflict: i18n.t('ide.conflictNotice'),
      })
      if (!isStillValid() || !chunked) return false
      applyLoaded(chunked.contentUtf8, chunked.sha256, chunked.byteLength, false)
      return true
    } catch (err) {
      if (!isStillValid()) return false
      const pe = normalizeProtocolError(err)
      if (pe.code === 'unauthorized') {
        set((s) => ({ ideLoadingPath: null, workspaceFilesErrorByKey: { ...s.workspaceFilesErrorByKey, [`${scopeId}:`]: pe } }) as Partial<T>)
        return false
      }
      const isTooLarge = pe.code === 'validation_failed' && /2 MiB|MAX_CHUNKED_FILE_BYTES|limit/i.test(pe.message)
      const displayMsg = isTooLarge ? i18n.t('ide.fileTooLarge') : pe.message
      setExt((s) => ({ ideLoadingPath: null, ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: displayMsg } }))
      get().pushToast({ tone: 'err', text: displayMsg, code: pe.code })
      return false
    }
  }

  const performSaveWorkspaceFile = async (
    sessionId: SessionId,
    scopeId: WorkspaceScopeId,
    relPath: string,
    forceChunked: boolean,
    skipLock = false,
  ): Promise<'saved' | 'conflict' | 'failed'> => {
    const saveKey = `${scopeId}:${relPath}`
    if (!skipLock && inFlightSaves.has(saveKey)) return 'failed'
    if (!skipLock) inFlightSaves.add(saveKey)
    try {
      const state = getExt()
      const isTruncated = Boolean(state.ideTruncatedByPath[relPath])
      const expectedSha = state.ideShaByPath[relPath] ?? null
      if (isTruncated || !expectedSha) {
        get().pushToast({ tone: 'err', text: i18n.t(isTruncated ? 'ide.truncatedReadonly' : 'ide.conflictNotice') })
        return 'failed'
      }
      const content = state.ideDraftsByPath[relPath] ?? state.ideContentByPath[relPath] ?? ''
      const rawBytes = utf8Encoder.encode(content)
      if (rawBytes.byteLength > MAX_CHUNKED_FILE_BYTES) {
        const msg = i18n.t('ide.fileTooLarge')
        setExt((s) => ({ ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: msg } }))
        get().pushToast({ tone: 'err', text: msg, code: 'validation_failed' })
        return 'failed'
      }
      const client = state.client
      const reqEpoch = workbenchEpoch
      const isStillValid = () => get().client === client && reqEpoch === workbenchEpoch
      set({ ideSavingPath: relPath } as Partial<T>)
      try {
        let nextSha: Sha256Hex | null = null
        const useLegacyWrite = !forceChunked && rawBytes.byteLength <= LEGACY_SINGLE_FRAME_MAX_BYTES
          && utf8Encoder.encode(JSON.stringify(content)).byteLength + utf8Encoder.encode(relPath).byteLength < 56_000
        if (useLegacyWrite) {
          const res = await client.command({ op: 'write_workspace_file', session_id: sessionId, scope_id: scopeId, rel_path: relPath, content_utf8: content, expected_sha256: expectedSha })
          if (!isStillValid()) return 'failed'
          if (res.op === 'workspace_file_written') nextSha = res.result.sha256
        } else {
          const res = await writeWorkspaceFileChunked(client, sessionId, scopeId, relPath, rawBytes, expectedSha, isStillValid, i18n.t('ide.fileTooLarge'))
          if (!isStillValid()) return 'failed'
          if (res) nextSha = res.sha256
        }
        if (nextSha) {
          setExt((s) => {
            const nextDrafts = { ...s.ideDraftsByPath }
            if (nextDrafts[relPath] === content) delete nextDrafts[relPath]
            return {
              ideSavingPath: null,
              ideContentByPath: { ...s.ideContentByPath, [relPath]: content },
              ideDraftsByPath: nextDrafts,
              ideShaByPath: { ...s.ideShaByPath, [relPath]: nextSha },
              ideByteLengthByPath: { ...s.ideByteLengthByPath, [relPath]: rawBytes.byteLength },
              ideConflictByPath: { ...s.ideConflictByPath, [relPath]: null },
              ideCandidateBackupByPath: { ...s.ideCandidateBackupByPath, [relPath]: null },
              ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: null },
            }
          })
          get().pushToast({ tone: 'ok', text: i18n.t('ide.savedToast', { path: relPath }) })
          return 'saved'
        }
        set({ ideSavingPath: null } as Partial<T>)
        return 'failed'
      } catch (err) {
        if (!isStillValid()) return 'failed'
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set((s) => ({ ideSavingPath: null, workspaceFilesErrorByKey: { ...s.workspaceFilesErrorByKey, [`${scopeId}:`]: pe } }) as Partial<T>)
          return 'failed'
        }
        if (pe.code === 'secret_redaction_blocked') {
          const msg = i18n.t('ide.saveSecretRedactionBlocked')
          setExt((s) => ({
            ideSavingPath: null,
            ideFileErrorByPath: { ...s.ideFileErrorByPath, [relPath]: msg },
          }))
          get().pushToast({ tone: 'err', text: msg, code: 'secret_redaction_blocked' })
          return 'failed'
        }
        if (pe.code === 'conflict') {
          setExt((s) => ({
            ideSavingPath: null,
            ideConflictByPath: { ...s.ideConflictByPath, [relPath]: i18n.t('ide.conflictNotice') },
            ideCandidateBackupByPath: { ...s.ideCandidateBackupByPath, [relPath]: content },
          }))
          get().pushToast({ tone: 'err', text: i18n.t('ide.conflictNotice'), code: 'conflict' })
          return 'conflict'
        }
        set({ ideSavingPath: null } as Partial<T>)
        notifyErr(pe)
        return 'failed'
      }
    } finally {
      if (!skipLock) inFlightSaves.delete(saveKey)
    }
  }

  return {
    turnDiffBySession: {}, replyToBySession: {}, richAttachmentsBySession: {},
    workspaceFilesByKey: {}, workspaceFilesErrorByKey: {}, workspaceTreeVersionByScope: {}, unknownSideEffectInspectReq: null,
    ideOpenTabs: [], ideActivePath: null, ideContentByPath: {}, ideDraftsByPath: {},
    ideShaByPath: {}, ideByteLengthByPath: {}, ideConflictByPath: {},
    ideCandidateBackupByPath: {}, ideFileErrorByPath: {}, ideTruncatedByPath: {},
    ideLoadingPath: null, ideSavingPath: null, ideJumpTarget: null,
    workbenchTabs: readW3Storage<WorkbenchTab[]>('workbenchTabs', [{ id: 'wb-browser', kind: 'browser' }]),
    activeWorkbenchTabId: readW3Storage<string | null>('activeWorkbenchTabId', 'wb-browser'),
    revertingHunkBySession: {}, pendingDiffAnnotationsBySession: {},

    setReplyTo: (sessionId, ref) => set((s) => ({ replyToBySession: { ...s.replyToBySession, [sessionId]: ref } }) as Partial<T>),

    addRichAttachments: (sessionId, items) => {
      if (items.length === 0) return
      set((s) => ({ richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [...(s.richAttachmentsBySession[sessionId] ?? []), ...items] } }) as Partial<T>)
      get().onSessionDraftMutated(sessionId, 'attachments')
    },

    removeRichAttachment: (sessionId, id) => {
      const target = (get().richAttachmentsBySession[sessionId] ?? []).find((a) => a.id === id)
      if (target) revokeTrackedObjectUrl(target.previewDataUrl)
      set((s) => ({ richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: (s.richAttachmentsBySession[sessionId] ?? []).filter((a) => a.id !== id) } }) as Partial<T>)
      get().onSessionDraftMutated(sessionId, 'attachments')
    },

    clearRichAttachments: (sessionId, revoke = false) => {
      if (revoke) revokeAttachmentObjectUrls(get().richAttachmentsBySession[sessionId])
      set((s) => ({ richAttachmentsBySession: { ...s.richAttachmentsBySession, [sessionId]: [] } }) as Partial<T>)
      get().onSessionDraftMutated(sessionId, 'attachments')
    },

    loadWorkspaceFiles: async (sessionId, scopeId, relDir = null, opts) => {
      const client = get().client
      const key = `${scopeId}:${relDir ?? ''}`
      const rootKey = `${scopeId}:`
      const reqEpoch = workbenchEpoch
      const nextSeq = (loadFilesSeqByKey.get(key) ?? 0) + 1
      loadFilesSeqByKey.set(key, nextSeq)
      try {
        const res = await client.query({ op: 'list_workspace_files', session_id: sessionId, scope_id: scopeId, rel_dir: relDir, max_entries: 500 })
        if (get().client !== client || reqEpoch !== workbenchEpoch || loadFilesSeqByKey.get(key) !== nextSeq) return []
        if (res.op === 'workspace_files') {
          set((s) => {
            const nextErrors: Record<string, ProtocolError | null> = { ...s.workspaceFilesErrorByKey, [key]: null, [rootKey]: null }
            for (const [errKey, errVal] of Object.entries(s.workspaceFilesErrorByKey)) {
              if (errKey.startsWith(rootKey) && errVal?.code === 'unauthorized') nextErrors[errKey] = null
            }
            return {
              workspaceFilesByKey: upsertRecordWithLru(
                s.workspaceFilesByKey,
                key,
                res.entries,
                MAX_WORKSPACE_FILES_CACHE_KEYS,
              ),
              workspaceFilesErrorByKey: nextErrors,
            } as Partial<T>
          })
          return res.entries
        }
        return []
      } catch (err) {
        if (get().client !== client || reqEpoch !== workbenchEpoch || loadFilesSeqByKey.get(key) !== nextSeq) return []
        const pe = normalizeProtocolError(err)
        if (pe.code === 'unauthorized') {
          set((s) => ({ workspaceFilesErrorByKey: { ...s.workspaceFilesErrorByKey, [key]: pe, [rootKey]: pe } }) as Partial<T>)
          return []
        }
        set((s) => ({ workspaceFilesErrorByKey: { ...s.workspaceFilesErrorByKey, [key]: pe } }) as Partial<T>)
        if (!opts?.silent) notifyErr(pe)
        return []
      }
    },

    bumpWorkspaceTreeVersion: (scopeId) =>
      set((s) => ({
        workspaceTreeVersionByScope: {
          ...s.workspaceTreeVersionByScope,
          [scopeId]: (s.workspaceTreeVersionByScope[scopeId] ?? 0) + 1,
        },
      }) as Partial<T>),

    requestInspectUnknownSideEffect: (sessionId, turnId) => {
      inspectUnknownSeq += 1
      set({ unknownSideEffectInspectReq: { seq: inspectUnknownSeq, sessionId, turnId } } as Partial<T>)
    },

    openWorkspaceFile: (sessionId, scopeId, relPath, line) => performOpenWorkspaceFile(sessionId, scopeId, relPath, line, false),
    openWorkspaceFileChunked: (sessionId, scopeId, relPath, line) => performOpenWorkspaceFile(sessionId, scopeId, relPath, line, true),

    openVirtualPreviewFile: (virtualPath, content) => {
      setExt((s) => ({
        ideOpenTabs: s.ideOpenTabs.includes(virtualPath) ? s.ideOpenTabs : [...s.ideOpenTabs, virtualPath],
        ideActivePath: virtualPath,
        ideContentByPath: { ...s.ideContentByPath, [virtualPath]: content },
        ideByteLengthByPath: { ...s.ideByteLengthByPath, [virtualPath]: utf8Encoder.encode(content).byteLength },
        ideConflictByPath: { ...s.ideConflictByPath, [virtualPath]: null },
      }))
      get().openWorkbenchTab('ide')
    },

    updateIdeDraft: (relPath, content) => set((s) => ({ ideDraftsByPath: { ...s.ideDraftsByPath, [relPath]: content } }) as Partial<T>),

    saveWorkspaceFile: (sessionId, scopeId, relPath) => performSaveWorkspaceFile(sessionId, scopeId, relPath, false),
    saveWorkspaceFileChunked: (sessionId, scopeId, relPath) => performSaveWorkspaceFile(sessionId, scopeId, relPath, true),

    reloadWorkspaceFilePreservingCandidate: async (sessionId, scopeId, relPath) => {
      const candidate = getExt().ideDraftsByPath[relPath] ?? getExt().ideCandidateBackupByPath[relPath] ?? null
      const ok = await performOpenWorkspaceFile(sessionId, scopeId, relPath, undefined, false)
      if (!ok) return false
      setExt((s) => {
        const nextDrafts = { ...s.ideDraftsByPath }
        delete nextDrafts[relPath]
        return {
          ideDraftsByPath: nextDrafts,
          ideCandidateBackupByPath: { ...s.ideCandidateBackupByPath, [relPath]: candidate },
          ideConflictByPath: { ...s.ideConflictByPath, [relPath]: null },
        }
      })
      return true
    },

    restoreIdeCandidate: (relPath) => {
      const backup = getExt().ideCandidateBackupByPath[relPath]
      if (backup != null) set((s) => ({ ideDraftsByPath: { ...s.ideDraftsByPath, [relPath]: backup } }) as Partial<T>)
    },

    dismissIdeCandidateBackup: (relPath) => setExt((s) => ({ ideCandidateBackupByPath: { ...s.ideCandidateBackupByPath, [relPath]: null } })),

    forceReapplyIdeCandidate: async (sessionId, scopeId, relPath) => {
      const saveKey = `${scopeId}:${relPath}`
      if (inFlightSaves.has(saveKey)) return 'failed'
      inFlightSaves.add(saveKey)
      try {
        const candidate = getExt().ideDraftsByPath[relPath] ?? getExt().ideCandidateBackupByPath[relPath]
        if (candidate == null) return 'failed'
        const client = get().client
        const reqEpoch = workbenchEpoch
        const refreshed = await performOpenWorkspaceFile(sessionId, scopeId, relPath, undefined, false)
        if (!refreshed || get().client !== client || reqEpoch !== workbenchEpoch) return 'failed'
        set((s) => ({ ideDraftsByPath: { ...s.ideDraftsByPath, [relPath]: candidate } }) as Partial<T>)
        return await performSaveWorkspaceFile(sessionId, scopeId, relPath, false, true)
      } finally { inFlightSaves.delete(saveKey) }
    },

    closeIdeTab: (relPath) => {
      setExt((s) => {
        const nextTabs = s.ideOpenTabs.filter((p) => p !== relPath)
        const omitPath = <V,>(rec: Record<string, V>): Record<string, V> => {
          if (!(relPath in rec)) return rec
          const next = { ...rec }
          delete next[relPath]
          return next
        }
        return {
          ideOpenTabs: nextTabs,
          ideActivePath: s.ideActivePath === relPath ? nextTabs[nextTabs.length - 1] ?? null : s.ideActivePath,
          ideContentByPath: omitPath(s.ideContentByPath),
          ideDraftsByPath: omitPath(s.ideDraftsByPath),
          ideShaByPath: omitPath(s.ideShaByPath),
          ideByteLengthByPath: omitPath(s.ideByteLengthByPath),
          ideConflictByPath: omitPath(s.ideConflictByPath),
          ideCandidateBackupByPath: omitPath(s.ideCandidateBackupByPath),
          ideFileErrorByPath: omitPath(s.ideFileErrorByPath),
          ideTruncatedByPath: omitPath(s.ideTruncatedByPath),
        }
      })
      ;(get() as T & { clearIdeCheckoutWarning?: (p: string) => void }).clearIdeCheckoutWarning?.(relPath)
    },

    revealWorkspaceFile: async (sessionId, scopeId, relPath) => {
      const client = get().client
      if (!client.revealInFinder) { get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') }); return false }
      try {
        await client.revealInFinder({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') get().pushToast({ tone: 'info', text: i18n.t('ide.revealDemoToast', { path: relPath }) })
        return true
      } catch (err) { notifyErr(err); return false }
    },

    openWorkspaceFileWith: async (sessionId, scopeId, relPath) => {
      const client = get().client
      if (!client.openWith) { get().pushToast({ tone: 'info', text: i18n.t('ide.desktopOnlyAction') }); return false }
      try {
        await client.openWith({ sessionId, scopeId, relPath })
        if (client.mode === 'demo') get().pushToast({ tone: 'info', text: i18n.t('ide.openWithDemoToast', { path: relPath }) })
        return true
      } catch (err) { notifyErr(err); return false }
    },

    setIdeActivePath: (relPath) => set({ ideActivePath: relPath } as Partial<T>),

    loadTurnDiff: async (sessionId, turnId = null, opts) => {
      const client = get().client
      const reqEpoch = workbenchEpoch
      const nextSeq = (loadTurnDiffSeqBySession.get(sessionId) ?? 0) + 1
      loadTurnDiffSeqBySession.set(sessionId, nextSeq)
      const isStillValid = () =>
        get().client === client &&
        reqEpoch === workbenchEpoch &&
        loadTurnDiffSeqBySession.get(sessionId) === nextSeq
      try {
        const res = await client.query({ op: 'get_turn_diff', session_id: sessionId, turn_id: turnId })
        if (!isStillValid() || res.op !== 'turn_diff') return null
        set((s) => ({
          turnDiffBySession: upsertRecordWithLru(
            s.turnDiffBySession,
            sessionId,
            res.diff,
            MAX_TURN_DIFF_SESSIONS,
          ),
        }) as Partial<T>)
        return res.diff
      } catch (err) {
        if (!isStillValid()) return null
        const pe = normalizeProtocolError(err)
        if (pe.code === 'not_found') {
          const emptyDiff: TurnDiffSnapshot = {
            session_id: sessionId,
            turn_id: turnId ?? null,
            checkpoint_available: false,
            total_added_lines: 0,
            total_removed_lines: 0,
            files: [],
            generated_at_ms: Date.now(),
          }
          set((s) => ({
            turnDiffBySession: upsertRecordWithLru(
              s.turnDiffBySession,
              sessionId,
              emptyDiff,
              MAX_TURN_DIFF_SESSIONS,
            ),
          }) as Partial<T>)
          return emptyDiff
        }
        const isRunning =
          Boolean(get().liveTurns[sessionId]) ||
          Boolean(get().sessions.find((x) => x.session_id === sessionId)?.is_running)
        if (pe.code === 'conflict' && (opts?.silent || isRunning)) return null
        if (!opts?.silent) notifyErr(pe)
        return null
      }
    },

    invalidateTurnDiff: (sessionId) => {
      loadTurnDiffSeqBySession.set(sessionId, (loadTurnDiffSeqBySession.get(sessionId) ?? 0) + 1)
      if (!(sessionId in get().turnDiffBySession)) return
      set((s) => {
        if (!(sessionId in s.turnDiffBySession)) return s as Partial<T>
        const nextTurnDiff = { ...s.turnDiffBySession }
        delete nextTurnDiff[sessionId]
        return { turnDiffBySession: nextTurnDiff } as Partial<T>
      })
    },

    revertTurnCheckpoint: async (sessionId, turnId) => {
      const client = get().client
      try {
        const res = await client.command({ op: 'revert_turn_checkpoint', session_id: sessionId, turn_id: turnId })
        if (get().client !== client || res.op !== 'turn_checkpoint_reverted') return false
        await getExt().loadTurnDiff(sessionId, turnId, { silent: true })
        if (get().client !== client) return false
        get().pushToast({ tone: 'ok', text: i18n.t('diff.revertedToast', { count: res.reverted_files.length }) })
        return true
      } catch (err) { if (get().client === client) notifyErr(err); return false }
    },

    revertTurnHunk: async (sessionId, turnId, relPath, hunkIndex, expectedSha256) => {
      if (get().revertingHunkBySession[sessionId]) return 'failed'
      const client = get().client
      set((s) => ({ revertingHunkBySession: { ...s.revertingHunkBySession, [sessionId]: `${relPath}:${hunkIndex}` } }) as Partial<T>)
      try {
        const res = await client.command({ op: 'revert_turn_hunk', session_id: sessionId, turn_id: turnId, rel_path: relPath, hunk_index: hunkIndex, expected_sha256: expectedSha256 })
        if (get().client !== client || res.op !== 'turn_hunk_reverted') return 'failed'
        await get().loadTurnDiff(sessionId, turnId)
        if (get().client !== client) return 'failed'
        get().pushToast({ tone: 'ok', text: i18n.t('diff.hunkRevertedToast', { path: relPath }) })
        return 'reverted'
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
        if (get().client === client) set((s) => ({ revertingHunkBySession: { ...s.revertingHunkBySession, [sessionId]: null } }) as Partial<T>)
      }
    },

    addDiffAnnotation: (sessionId, ref) => {
      const validated = validateDiffAnnotationRef(ref, (get().pendingDiffAnnotationsBySession[sessionId] ?? []).length)
      if (!validated.ok) return validated
      diffAnnSeq += 1
      const item: PendingDiffAnnotation = { id: `dann_${Date.now()}_${diffAnnSeq}`, ref: validated.normalized }
      set((s) => ({ pendingDiffAnnotationsBySession: { ...s.pendingDiffAnnotationsBySession, [sessionId]: [...(s.pendingDiffAnnotationsBySession[sessionId] ?? []), item] } }) as Partial<T>)
      return { ok: true, item }
    },

    removeDiffAnnotation: (sessionId, id) =>
      set((s) => ({ pendingDiffAnnotationsBySession: { ...s.pendingDiffAnnotationsBySession, [sessionId]: (s.pendingDiffAnnotationsBySession[sessionId] ?? []).filter((a) => a.id !== id) } }) as Partial<T>),

    clearDiffAnnotations: (sessionId) => set((s) => ({ pendingDiffAnnotationsBySession: { ...s.pendingDiffAnnotationsBySession, [sessionId]: [] } }) as Partial<T>),

    resetWorkbenchTransient: () => {
      workbenchEpoch += 1; openFileSeq += 1; loadFilesSeqByKey.clear(); loadTurnDiffSeqBySession.clear(); inFlightSaves.clear()
      setExt({
        workspaceFilesErrorByKey: {}, workspaceTreeVersionByScope: {}, unknownSideEffectInspectReq: null,
        revertingHunkBySession: {}, pendingDiffAnnotationsBySession: {},
        turnDiffBySession: {}, ideByteLengthByPath: {}, ideCandidateBackupByPath: {}, ideFileErrorByPath: {},
      })
    },

    clearWorkspaceWorkbenchState: (scopeId, affectedSessionIds = []) => {
      const prefix = `${scopeId}:`
      const affectedSet = new Set(affectedSessionIds)
      const state = getExt()
      const activeSid = state.activeSessionId
      const activeSnap = activeSid ? state.snapshots[activeSid] : undefined
      const activeSess = activeSid ? state.sessions.find((x) => x.session_id === activeSid) : undefined
      const activeWs = activeSnap?.summary.workspace ?? activeSess?.workspace
      const activeMatchesScope = Boolean(
        (activeSid && affectedSet.has(activeSid)) ||
          (activeWs && activeWs.kind !== 'unbound' && activeWs.scope_id === scopeId) ||
          !activeWs ||
          activeWs.kind === 'unbound',
      )

      if (activeMatchesScope) {
        workbenchEpoch += 1
        openFileSeq += 1
      }
      for (const k of [...loadFilesSeqByKey.keys()]) {
        if (k.startsWith(prefix)) loadFilesSeqByKey.delete(k)
      }
      for (const sid of affectedSet) {
        loadTurnDiffSeqBySession.set(sid, (loadTurnDiffSeqBySession.get(sid) ?? 0) + 1)
      }

      setExt((s) => {
        const nextFiles: typeof s.workspaceFilesByKey = {}
        for (const [k, v] of Object.entries(s.workspaceFilesByKey)) {
          if (!k.startsWith(prefix)) nextFiles[k] = v
        }
        const nextFileErrors: typeof s.workspaceFilesErrorByKey = {}
        for (const [k, v] of Object.entries(s.workspaceFilesErrorByKey)) {
          if (!k.startsWith(prefix)) nextFileErrors[k] = v
        }
        const nextTreeVer = { ...s.workspaceTreeVersionByScope }
        delete nextTreeVer[scopeId]

        const nextTurnDiff = { ...s.turnDiffBySession }
        const nextAnnotations = { ...s.pendingDiffAnnotationsBySession }
        for (const sid of affectedSet) {
          delete nextTurnDiff[sid]
          delete nextAnnotations[sid]
        }

        if (!activeMatchesScope) {
          return {
            workspaceFilesByKey: nextFiles,
            workspaceFilesErrorByKey: nextFileErrors,
            workspaceTreeVersionByScope: nextTreeVer,
            turnDiffBySession: nextTurnDiff,
            pendingDiffAnnotationsBySession: nextAnnotations,
          }
        }

        const isVirtualPath = (p: string) => p.startsWith('attached/')
        const keepVirtualRecord = <V,>(rec: Record<string, V>): Record<string, V> => {
          const out: Record<string, V> = {}
          for (const [k, v] of Object.entries(rec)) {
            if (isVirtualPath(k)) out[k] = v
          }
          return out
        }

        const nextTabs = s.ideOpenTabs.filter(isVirtualPath)
        const nextActivePath =
          s.ideActivePath && isVirtualPath(s.ideActivePath)
            ? s.ideActivePath
            : (nextTabs[nextTabs.length - 1] ?? null)
        const hasVirtualPreview = nextTabs.length > 0
        const nextWorkbenchTabs = s.workbenchTabs.flatMap((tb) => {
          if (tb.kind === 'diff' || tb.kind === 'worktree') return []
          if (tb.kind === 'ide') {
            if (!hasVirtualPreview) return []
            const virtualTitle = nextActivePath ? (nextActivePath.split('/').pop() ?? nextActivePath) : undefined
            return [{ ...tb, title: virtualTitle }]
          }
          return [tb]
        })
        const nextActiveWorkbenchTabId =
          s.activeWorkbenchTabId && nextWorkbenchTabs.some((tb) => tb.id === s.activeWorkbenchTabId)
            ? s.activeWorkbenchTabId
            : (nextWorkbenchTabs[nextWorkbenchTabs.length - 1]?.id ?? null)
        writeW3Storage('workbenchTabs', nextWorkbenchTabs)
        writeW3Storage('activeWorkbenchTabId', nextActiveWorkbenchTabId)

        return {
          workspaceFilesByKey: nextFiles,
          workspaceFilesErrorByKey: nextFileErrors,
          workspaceTreeVersionByScope: nextTreeVer,
          turnDiffBySession: nextTurnDiff,
          pendingDiffAnnotationsBySession: nextAnnotations,
          workbenchTabs: nextWorkbenchTabs,
          activeWorkbenchTabId: nextActiveWorkbenchTabId,
          ideOpenTabs: nextTabs,
          ideActivePath: nextActivePath,
          ideLoadingPath: s.ideLoadingPath && isVirtualPath(s.ideLoadingPath) ? s.ideLoadingPath : null,
          ideSavingPath: s.ideSavingPath && isVirtualPath(s.ideSavingPath) ? s.ideSavingPath : null,
          ideJumpTarget: s.ideJumpTarget && isVirtualPath(s.ideJumpTarget.path) ? s.ideJumpTarget : null,
          ideContentByPath: keepVirtualRecord(s.ideContentByPath),
          ideDraftsByPath: keepVirtualRecord(s.ideDraftsByPath),
          ideShaByPath: keepVirtualRecord(s.ideShaByPath),
          ideByteLengthByPath: keepVirtualRecord(s.ideByteLengthByPath),
          ideConflictByPath: keepVirtualRecord(s.ideConflictByPath),
          ideCandidateBackupByPath: keepVirtualRecord(s.ideCandidateBackupByPath),
          ideFileErrorByPath: keepVirtualRecord(s.ideFileErrorByPath),
          ideTruncatedByPath: keepVirtualRecord(s.ideTruncatedByPath),
        }
      })
    },

    compactSessionContext: async (sessionId, focusHint = null) => {
      try {
        const trimmedHint = focusHint?.trim() ? focusHint.trim() : null
        const res = await get().client.command({ op: 'compact_session_context', session_id: sessionId, ...(trimmedHint ? { focus_hint: trimmedHint } : {}) })
        if (res.op !== 'session_context_compacted') return false
        set((s) => {
          const snap = s.snapshots[sessionId]
          return snap
            ? ({
                snapshots: upsertSnapshotWithLru(
                  s.snapshots,
                  sessionId,
                  { ...snap, context_usage: res.after },
                  [s.activeSessionId, sessionId, ...s.splitPaneSessionIds],
                ),
              } as Partial<T>)
            : (s as Partial<T>)
        })
        void get().refreshSessionSnapshot(sessionId)
        get().pushToast({ tone: 'ok', text: i18n.t('chat.compactedToast', { before: Math.round(res.before.used_tokens / 1000), after: Math.round(res.after.used_tokens / 1000) }) })
        return true
      } catch (err) { notifyErr(err); return false }
    },

    setContextPolicy: async (sessionId, autoCompactThresholdPct = null, workingBudgetTokens = null) => {
      try {
        const res = await get().client.command({ op: 'set_context_policy', session_id: sessionId, auto_compact_threshold_pct: autoCompactThresholdPct, working_budget_tokens: workingBudgetTokens })
        if (res.op !== 'context_policy_updated') return false
        set((s) => {
          const snap = s.snapshots[sessionId]
          if (!snap) return s as Partial<T>
          const prevUsage = snap.context_usage ?? { used_tokens: 0, window_tokens: 0 }
          return {
            snapshots: upsertSnapshotWithLru(
              s.snapshots,
              sessionId,
              {
                ...snap,
                context_usage: {
                  ...prevUsage,
                  auto_compact_threshold_pct: res.auto_compact_threshold_pct ?? null,
                  working_budget_tokens: res.working_budget_tokens ?? null,
                },
              },
              [s.activeSessionId, sessionId, ...s.splitPaneSessionIds],
            ),
          } as Partial<T>
        })
        return true
      } catch (err) { notifyErr(err); return false }
    },

    handoffSession: async (sessionId, focusHint = null) => {
      try {
        const trimmedHint = focusHint?.trim() ? focusHint.trim() : null
        const res = await get().client.command({ op: 'handoff_session', command_id: nextW3CommandId('handoff'), session_id: sessionId, focus_hint: trimmedHint })
        if (res.op !== 'session_handed_off') return null
        set((s) => ({ sessions: [res.summary, ...s.sessions.filter((x) => x.session_id !== res.summary.session_id)] }) as Partial<T>)
        await get().selectSession(res.summary.session_id)
        get().pushToast({ tone: 'ok', text: i18n.t('contextWindow.handoffToast', { title: res.summary.title }) })
        return res.summary
      } catch (err) { notifyErr(err); return null }
    },

    reviewProposedPlan: async (sessionId, planId, approved, revisionNote = null, transitionToMode?: SessionPermissionMode | null) => {
      try {
        const client = get().client
        const payload = {
          op: 'review_proposed_plan' as const, session_id: sessionId, plan_id: planId,
          approved, revision_note: revisionNote, ...(approved && transitionToMode ? { transition_to_mode: transitionToMode } : {}),
        }
        const needsNative = approved && (transitionToMode === 'workspace_auto' || transitionToMode === 'full_autonomy')
        const res = needsNative && client.mode === 'tauri' && client.nativeCommand ? await client.nativeCommand(payload) : await client.command(payload)
        return res.op === 'proposed_plan_reviewed'
      } catch (err) { notifyErr(err); return false }
    },

    openWorkbenchTab: (kind, title) => {
      set((s) => {
        const existing = kind !== 'launcher' ? s.workbenchTabs.find((tb) => tb.kind === kind) : undefined
        if (existing) {
          if (title && existing.title !== title) {
            const nextTabs = s.workbenchTabs.map((tb) => (tb.id === existing.id ? { ...tb, title } : tb))
            writeW3Storage('workbenchTabs', nextTabs); writeW3Storage('activeWorkbenchTabId', existing.id)
            return { workbenchTabs: nextTabs, activeWorkbenchTabId: existing.id, sidecarOpen: true } as Partial<T>
          }
          writeW3Storage('activeWorkbenchTabId', existing.id)
          return { activeWorkbenchTabId: existing.id, sidecarOpen: true } as Partial<T>
        }
        const activeTab = s.workbenchTabs.find((tb) => tb.id === s.activeWorkbenchTabId)
        if (activeTab && activeTab.kind === 'launcher' && kind !== 'launcher') {
          const nextTabs = s.workbenchTabs.map((tb) => (tb.id === activeTab.id ? { ...tb, kind, title } : tb))
          writeW3Storage('workbenchTabs', nextTabs); writeW3Storage('activeWorkbenchTabId', activeTab.id)
          return { workbenchTabs: nextTabs, activeWorkbenchTabId: activeTab.id, sidecarOpen: true } as Partial<T>
        }
        const newTab: WorkbenchTab = { id: `wb-${kind}-${Date.now()}`, kind, title }
        const nextTabs = [...s.workbenchTabs, newTab]
        writeW3Storage('workbenchTabs', nextTabs); writeW3Storage('activeWorkbenchTabId', newTab.id)
        return { workbenchTabs: nextTabs, activeWorkbenchTabId: newTab.id, sidecarOpen: true } as Partial<T>
      })
    },

    activateWorkbenchTab: (id) => { writeW3Storage('activeWorkbenchTabId', id); set({ activeWorkbenchTabId: id } as Partial<T>) },

    closeWorkbenchTab: (id) => {
      set((s) => {
        const nextTabs = s.workbenchTabs.filter((tb) => tb.id !== id)
        const nextActive = s.activeWorkbenchTabId === id ? nextTabs[nextTabs.length - 1]?.id ?? null : s.activeWorkbenchTabId
        writeW3Storage('workbenchTabs', nextTabs); writeW3Storage('activeWorkbenchTabId', nextActive)
        return { workbenchTabs: nextTabs, activeWorkbenchTabId: nextActive } as Partial<T>
      })
    },

    addLauncherWorkbenchTab: () => get().openWorkbenchTab('launcher'),
  }
}
