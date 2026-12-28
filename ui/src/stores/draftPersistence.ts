// Wave 3.3B + ADE-CORE-P2 Wave P2-C: Daemon SQLite draft persistence (`GetSessionDraft` / `SaveSessionDraft`)
// with 250ms debounce, immediate flush on blur & attachment changes, single-flight serialization,
// 48 KiB budget guard, zero Live `localStorage` reads/writes, per-window `window_id` echo filter,
// optimistic CAS (`base_revision` -> `SessionDraftConflict`), and lossless 3-choice conflict merge.
import {
  isValidSha256Hex, MAX_SESSION_DRAFT_ATTACHMENTS, MAX_SESSION_DRAFT_COMBINED_BYTES,
  MAX_SESSION_DRAFT_STASHED_BYTES, MAX_SESSION_DRAFT_TEXT_BYTES, MAX_SESSION_DRAFT_TOKEN_BYTES,
  type CommandRequest, type DraftConflict, type SafeU64, type SessionDraftAttachment,
  type SessionId, type StreamDeltaEvent,
} from '@hexagon/protocol-ts'
import { revokeAttachmentObjectUrls, type RichComposerAttachment } from '@/lib/attachments'
import { formatBytes } from '@/lib/formatBytes'
import { generateCanonicalUuidV7 } from './workspaceWorkbenchSlice'
import { readW3Storage, writeW3Storage } from './storage'
import type { DraftConflictChoice, DraftSaveWarning, W3Slice, W3SliceHost } from './w3Types'

export const DRAFT_DEBOUNCE_MS = 250
export const PERSISTED_DRAFTS_KEY = 'persistedSessionDrafts'
export const STASHED_DRAFTS_KEY = 'stashedDraftBySession'

const utf8Encoder = new TextEncoder()
export const draftUtf8Bytes = (text: string): number => utf8Encoder.encode(text).length

export function hasIllegalDraftControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function hasInvalidTokenChar(tok: string): boolean {
  if (/\s/.test(tok)) return true
  for (let i = 0; i < tok.length; i += 1) {
    const code = tok.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

const attPrimaryKey = (a: Pick<RichComposerAttachment, 'fileName' | 'label' | 'sizeBytes' | 'mimeType'>) =>
  `${a.fileName || a.label}\0${a.sizeBytes}\0${a.mimeType ?? ''}`
const attFallbackKey = (a: Pick<RichComposerAttachment, 'fileName' | 'label' | 'sizeBytes'>) =>
  `${a.fileName || a.label}\0${a.sizeBytes}`

// Demo-mode-only local persistence helpers (NEVER invoked in Live mode).
export const readPersistedDrafts = (): Record<SessionId, string> => readW3Storage<Record<SessionId, string>>(PERSISTED_DRAFTS_KEY, {})
export function writePersistedDraft(sessionId: SessionId, text: string): void {
  const all = readPersistedDrafts()
  if (text.length > 0) all[sessionId] = text
  else delete all[sessionId]
  writeW3Storage(PERSISTED_DRAFTS_KEY, all)
}
export const readPersistedStashedDrafts = (): Record<SessionId, string | null> =>
  readW3Storage<Record<SessionId, string | null>>(STASHED_DRAFTS_KEY, {})
export const writePersistedStashedDrafts = (map: Record<SessionId, string | null>): void =>
  writeW3Storage(STASHED_DRAFTS_KEY, map)

export function mapSessionDraftAttachmentToRich(att: SessionDraftAttachment): RichComposerAttachment {
  const missing = Boolean(att.missing)
  return {
    id: `persisted-${att.attachment_id}`,
    kind: att.asset_kind === 'image' ? 'image' : att.asset_kind === 'folder' ? 'folder' : 'file',
    assetKind: att.asset_kind, label: att.display_name, fileName: att.display_name, detail: formatBytes(att.byte_len),
    content: '', mimeType: att.mime_type, sizeBytes: att.byte_len, persistedAttachmentId: att.attachment_id,
    missingOnDisk: missing, attachmentToken: missing ? undefined : (att.resend_token ?? undefined),
    previewHash: att.preview_hash ?? undefined, width: att.width ?? undefined, height: att.height ?? undefined,
    folderFileCount: att.folder_file_count ?? undefined, folderTruncated: Boolean(att.folder_truncated),
  }
}

export function partitionDraftAttachments(attachments: readonly RichComposerAttachment[]) {
  const retained = new Set<string>()
  const tokens = new Set<string>()
  for (const att of attachments) {
    if (att.persistedAttachmentId) { if (isValidSha256Hex(att.persistedAttachmentId)) retained.add(att.persistedAttachmentId) }
    else if (att.attachmentToken) tokens.add(att.attachmentToken)
  }
  return { retainedAttachmentIds: [...retained], newAttachmentTokens: [...tokens] }
}

export function validateDraftForSave(
  text: string, stashedText: string | null, tokens: readonly string[], retained: readonly string[],
): DraftSaveWarning | null {
  if (hasIllegalDraftControlChar(text) || (stashedText !== null && hasIllegalDraftControlChar(stashedText))) {
    return { code: 'invalid_control_chars', messageKey: 'composerDraft.invalidControlCharsWarning' }
  }
  const textBytes = draftUtf8Bytes(text)
  if (textBytes > MAX_SESSION_DRAFT_TEXT_BYTES) return { code: 'text_too_large', messageKey: 'composerDraft.textTooLargeWarning', maxBytes: MAX_SESSION_DRAFT_TEXT_BYTES }
  const stashedBytes = stashedText !== null ? draftUtf8Bytes(stashedText) : 0
  if (stashedBytes > MAX_SESSION_DRAFT_STASHED_BYTES) return { code: 'stashed_too_large', messageKey: 'composerDraft.stashedTooLargeWarning', maxBytes: MAX_SESSION_DRAFT_STASHED_BYTES }
  if (textBytes + stashedBytes > MAX_SESSION_DRAFT_COMBINED_BYTES) return { code: 'combined_too_large', messageKey: 'composerDraft.combinedTooLargeWarning', maxBytes: MAX_SESSION_DRAFT_COMBINED_BYTES }
  if (tokens.length + retained.length > MAX_SESSION_DRAFT_ATTACHMENTS) return { code: 'too_many_attachments', messageKey: 'composerDraft.tooManyAttachmentsWarning', maxAttachments: MAX_SESSION_DRAFT_ATTACHMENTS }
  if (tokens.some((tok) => tok.length === 0 || draftUtf8Bytes(tok) > MAX_SESSION_DRAFT_TOKEN_BYTES || hasInvalidTokenChar(tok))) {
    return { code: 'invalid_control_chars', messageKey: 'composerDraft.invalidControlCharsWarning' }
  }
  return null
}

function mergeHydratedDraftAttachments(
  current: readonly RichComposerAttachment[],
  hydrated: readonly RichComposerAttachment[],
  consumed: ReadonlySet<string>,
  retainedAtSend: ReadonlySet<string>,
): { merged: RichComposerAttachment[]; toRevoke: RichComposerAttachment[]; droppedInFlight: boolean } {
  const survivingConsumed = current.filter((a) => !a.persistedAttachmentId && Boolean(a.attachmentToken && consumed.has(a.attachmentToken)))
  const retainedIds = new Set(current.map((a) => a.persistedAttachmentId).filter((id): id is string => Boolean(id)))
  const pendingNew = current.filter((a) => !a.persistedAttachmentId && !(a.attachmentToken && consumed.has(a.attachmentToken)))
  const unmatched = [...survivingConsumed]
  const kept: RichComposerAttachment[] = []
  let droppedInFlight = false
  for (const h of hydrated) {
    if (h.persistedAttachmentId && retainedAtSend.has(h.persistedAttachmentId)) {
      if (retainedIds.has(h.persistedAttachmentId)) kept.push(h)
      else droppedInFlight = true
      continue
    }
    if (unmatched.length === 0) { droppedInFlight = true; continue }
    const pk = attPrimaryKey(h)
    let idx = unmatched.findIndex((c) => attPrimaryKey(c) === pk)
    if (idx < 0) idx = unmatched.findIndex((c) => attFallbackKey(c) === attFallbackKey(h))
    if (idx >= 0) { unmatched.splice(idx, 1); kept.push(h) }
    else droppedInFlight = true
  }
  const merged = [...kept, ...pendingNew]
  const survivingUrls = new Set(merged.map((a) => a.previewDataUrl).filter((u): u is string => Boolean(u)))
  const toRevoke = survivingConsumed.filter((a) => Boolean(a.previewDataUrl && !survivingUrls.has(a.previewDataUrl)))
  return { merged, toRevoke, droppedInFlight }
}

export function createDraftPersistenceHandlers<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
) {
  const selfWindowId = generateCanonicalUuidV7()
  const timers = new Map<SessionId, ReturnType<typeof setTimeout>>()
  const dirtyGen = new Map<SessionId, number>()
  const hydrationSeq = new Map<SessionId, number>()
  const inFlightSave = new Map<SessionId, Promise<void>>()
  const resaveQueued = new Set<SessionId>()
  const unsyncedSessions = new Set<SessionId>()
  const tombstoneRebased = new Set<SessionId>()
  const pendingUserSendSessions = new Set<SessionId>()
  const sessionEpoch = new Map<SessionId, number>()

  const clearTimer = (sid: SessionId) => { const t = timers.get(sid); if (t !== undefined) { clearTimeout(t); timers.delete(sid) } }
  const bumpDirty = (sid: SessionId) => { dirtyGen.set(sid, (dirtyGen.get(sid) ?? 0) + 1) }
  const bumpEpoch = (sid: SessionId) => { sessionEpoch.set(sid, (sessionEpoch.get(sid) ?? 0) + 1) }
  const hasUnsavedLocalDraft = (sid: SessionId) =>
    timers.has(sid) ||
    resaveQueued.has(sid) ||
    unsyncedSessions.has(sid) ||
    Boolean(get().draftSaveWarningBySession[sid]) ||
    Boolean(get().draftConflictBySession[sid])
  const setWarning = (sid: SessionId, warning: DraftSaveWarning | null) => {
    const cur = get().draftSaveWarningBySession[sid] ?? null
    if (cur?.code === warning?.code && cur?.messageKey === warning?.messageKey) return
    set((s) => ({ draftSaveWarningBySession: { ...s.draftSaveWarningBySession, [sid]: warning } }) as Partial<T>)
  }
  const setRevision = (sid: SessionId, revision: SafeU64) => {
    set((s) => ({ draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: revision } }) as Partial<T>)
  }
  const setConflict = (sid: SessionId, conflict: DraftConflict | null) => {
    set((s) => ({ draftConflictBySession: { ...s.draftConflictBySession, [sid]: conflict } }) as Partial<T>)
  }
  const readDraft = (sid: SessionId) => {
    const s = get()
    const text = s.draftsBySession[sid] ?? ''
    const rawStashed = s.stashedDraftBySession[sid] ?? null
    const stashedText = rawStashed && rawStashed.length > 0 ? rawStashed : null
    const { retainedAttachmentIds, newAttachmentTokens } = partitionDraftAttachments(s.richAttachmentsBySession[sid] ?? [])
    return { text, stashedText, retainedAttachmentIds, newAttachmentTokens, warning: validateDraftForSave(text, stashedText, newAttachmentTokens, retainedAttachmentIds) }
  }

  const dispatchSave = (sid: SessionId): Promise<void> => {
    clearTimer(sid)
    const client = get().client
    if (client.mode === 'demo') return Promise.resolve()
    const existing = inFlightSave.get(sid)
    if (existing) { resaveQueued.add(sid); return existing }
    const { text, stashedText, retainedAttachmentIds, newAttachmentTokens, warning } = readDraft(sid)
    if (warning) { setWarning(sid, warning); return Promise.resolve() }
    setWarning(sid, null)
    const epochAtStart = sessionEpoch.get(sid) ?? 0
    const dirtyAtStart = dirtyGen.get(sid) ?? 0
    const retainedAtSend = new Set(retainedAttachmentIds)
    const baseRevision: SafeU64 = get().draftRevisionBySession[sid] ?? 0
    const cmd: Extract<CommandRequest, { op: 'save_session_draft' }> = {
      op: 'save_session_draft',
      session_id: sid,
      text,
      base_revision: baseRevision,
      window_id: selfWindowId,
      ...(newAttachmentTokens.length > 0 ? { attachment_tokens: newAttachmentTokens } : {}),
      ...(retainedAttachmentIds.length > 0 ? { retained_attachment_ids: retainedAttachmentIds } : {}),
      ...(stashedText !== null ? { stashed_text: stashedText } : {}),
    }
    const consumed = new Set(newAttachmentTokens)
    const cmdPromise = client.command(cmd)
    let task: Promise<void> | null = null
    const run = (async () => {
      try {
        const res = await cmdPromise
        if (get().client !== client || (sessionEpoch.get(sid) ?? 0) !== epochAtStart) return
        if (res.op === 'session_draft_conflict') {
          const serverRev = res.conflict.server_revision ?? 0
          const serverWriter = res.conflict.server_writer_window_id ?? ''
          const isEmptyServerTombstone =
            !(res.conflict.server_text ?? '').trim() &&
            !(res.conflict.server_stashed_text ?? '').trim() &&
            (!serverWriter || serverWriter === selfWindowId)
          if (isEmptyServerTombstone && serverRev !== baseRevision && !tombstoneRebased.has(sid)) {
            tombstoneRebased.add(sid)
            setRevision(sid, serverRev)
            setConflict(sid, null)
            resaveQueued.add(sid)
            return
          }
          tombstoneRebased.delete(sid)
          unsyncedSessions.add(sid)
          resaveQueued.delete(sid)
          setConflict(sid, res.conflict)
          return
        }
        if (res.op !== 'session_draft_saved') { unsyncedSessions.add(sid); return }
        tombstoneRebased.delete(sid)
        setRevision(sid, res.revision ?? baseRevision + 1)
        setConflict(sid, null)
        if (consumed.size > 0 && !res.cleared) {
          const draftRes = await client.query({ op: 'get_session_draft', session_id: sid })
          if (get().client !== client || (sessionEpoch.get(sid) ?? 0) !== epochAtStart) return
          if (draftRes.op !== 'session_draft') { unsyncedSessions.add(sid); return }
          if (draftRes.draft?.revision != null) setRevision(sid, draftRes.draft.revision)
          const hydrated = (draftRes.draft?.attachments ?? []).map(mapSessionDraftAttachmentToRich)
          let toRevoke: RichComposerAttachment[] = []
          let droppedInFlight = false
          set((s) => {
            const out = mergeHydratedDraftAttachments(s.richAttachmentsBySession[sid] ?? [], hydrated, consumed, retainedAtSend)
            toRevoke = out.toRevoke
            droppedInFlight = out.droppedInFlight
            return { richAttachmentsBySession: { ...s.richAttachmentsBySession, [sid]: out.merged } } as Partial<T>
          })
          if (toRevoke.length > 0) revokeAttachmentObjectUrls(toRevoke)
          if (droppedInFlight) resaveQueued.add(sid)
        }
        if (get().client === client && (sessionEpoch.get(sid) ?? 0) === epochAtStart && (dirtyGen.get(sid) ?? 0) === dirtyAtStart && !resaveQueued.has(sid)) {
          unsyncedSessions.delete(sid)
        }
      } catch {
        if (get().client === client && (sessionEpoch.get(sid) ?? 0) === epochAtStart) unsyncedSessions.add(sid)
      } finally {
        if (task && inFlightSave.get(sid) === task) inFlightSave.delete(sid)
        if (get().client === client && (sessionEpoch.get(sid) ?? 0) === epochAtStart && resaveQueued.delete(sid)) void dispatchSave(sid)
      }
    })()
    task = run
    inFlightSave.set(sid, run)
    return run
  }

  const hydrateSessionDraft = async (sid: SessionId) => {
    const client = get().client
    if (client.mode === 'demo' || hasUnsavedLocalDraft(sid)) return
    const seq = (hydrationSeq.get(sid) ?? 0) + 1
    hydrationSeq.set(sid, seq)
    const startDirty = dirtyGen.get(sid) ?? 0
    const pending = inFlightSave.get(sid)
    if (pending) await pending.catch(() => {})
    if (get().client !== client || hydrationSeq.get(sid) !== seq || (dirtyGen.get(sid) ?? 0) !== startDirty || hasUnsavedLocalDraft(sid)) return
    try {
      const res = await client.query({ op: 'get_session_draft', session_id: sid })
      if (get().client !== client || hydrationSeq.get(sid) !== seq || (dirtyGen.get(sid) ?? 0) !== startDirty || hasUnsavedLocalDraft(sid) || res.op !== 'session_draft') return
      const draft = res.draft ?? null
      const rev: SafeU64 = draft ? (draft.revision ?? 1) : 0
      revokeAttachmentObjectUrls(get().richAttachmentsBySession[sid])
      set((s) => ({
        draftsBySession: { ...s.draftsBySession, [sid]: draft?.text ?? '' },
        stashedDraftBySession: { ...s.stashedDraftBySession, [sid]: draft?.stashed_text ?? null },
        richAttachmentsBySession: { ...s.richAttachmentsBySession, [sid]: (draft?.attachments ?? []).map(mapSessionDraftAttachmentToRich) },
        draftSaveWarningBySession: { ...s.draftSaveWarningBySession, [sid]: null },
        draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: rev },
        draftConflictBySession: { ...s.draftConflictBySession, [sid]: null },
      }) as Partial<T>)
    } catch { /* non-fatal hydration error */ }
  }

  const onSessionDraftMutated = (sid: SessionId, source: 'text' | 'stash' | 'attachments' | 'blur' = 'text') => {
    const s = get()
    if (s.client.mode === 'demo') {
      if (source === 'stash') writePersistedStashedDrafts(s.stashedDraftBySession)
      if (source === 'text' || source === 'stash') writePersistedDraft(sid, s.draftsBySession[sid] ?? '')
      return
    }
    if (source === 'blur') {
      if (get().draftConflictBySession[sid]) return
      if (timers.has(sid) || unsyncedSessions.has(sid)) void dispatchSave(sid)
      return
    }
    bumpDirty(sid)
    const { warning } = readDraft(sid)
    clearTimer(sid)
    if (warning) { resaveQueued.delete(sid); setWarning(sid, warning); return }
    setWarning(sid, null)
    const delayMs = source === 'attachments' ? 0 : DRAFT_DEBOUNCE_MS
    timers.set(sid, setTimeout(() => { void dispatchSave(sid) }, delayMs))
  }

  return {
    selfWindowId,
    hydrateSessionDraft,
    onSessionDraftMutated,
    flushPendingDraftSave: (sid: SessionId) =>
      get().client.mode !== 'demo' && (timers.has(sid) || unsyncedSessions.has(sid)) ? dispatchSave(sid) : Promise.resolve(),
    prepareSessionDraftForSend: async (sid: SessionId) => {
      clearTimer(sid); resaveQueued.delete(sid)
      if (get().client.mode === 'demo') return
      bumpDirty(sid)
      while (inFlightSave.has(sid)) { resaveQueued.delete(sid); await inFlightSave.get(sid)?.catch(() => {}) }
    },
    beginPendingUserSend: (sid: SessionId) => {
      pendingUserSendSessions.add(sid)
    },
    endPendingUserSend: (sid: SessionId) => {
      pendingUserSendSessions.delete(sid)
    },
    onSessionDraftSendOptimisticClear: (sid: SessionId) => {
      clearTimer(sid); resaveQueued.delete(sid); bumpEpoch(sid)
      if (get().client.mode === 'demo') writePersistedDraft(sid, '')
      else { setWarning(sid, null); setConflict(sid, null) }
    },
    onSessionDraftSendAccepted: (sid: SessionId) => {
      clearTimer(sid); resaveQueued.delete(sid); unsyncedSessions.delete(sid); tombstoneRebased.delete(sid); bumpEpoch(sid)
      setWarning(sid, null); setConflict(sid, null)
      if (get().client.mode !== 'demo' && (get().stashedDraftBySession[sid] ?? '').length > 0) onSessionDraftMutated(sid, 'stash')
    },
    onSessionDraftSendFailed: (sid: SessionId, restoredDraft: string) => {
      if (get().client.mode === 'demo') writePersistedDraft(sid, restoredDraft)
      else onSessionDraftMutated(sid, 'text')
    },
    clearSessionDraftPersistence: (sid: SessionId) => {
      clearTimer(sid); resaveQueued.delete(sid); unsyncedSessions.delete(sid); tombstoneRebased.delete(sid); pendingUserSendSessions.delete(sid); bumpEpoch(sid); dirtyGen.delete(sid); hydrationSeq.delete(sid)
      inFlightSave.delete(sid); setWarning(sid, null); setConflict(sid, null); setRevision(sid, 0)
      if (get().client.mode === 'demo') {
        writePersistedDraft(sid, '')
        const stashed = readPersistedStashedDrafts()
        if (sid in stashed) { delete stashed[sid]; writePersistedStashedDrafts(stashed) }
      }
    },
    migrateSessionDraftPersistence: (fromSid: SessionId, toSid: SessionId, carriedDraft: string) => {
      clearTimer(fromSid); resaveQueued.delete(fromSid); unsyncedSessions.delete(fromSid); bumpEpoch(fromSid); dirtyGen.delete(fromSid); hydrationSeq.delete(fromSid)
      setWarning(fromSid, null); setConflict(fromSid, null); setRevision(fromSid, 0)
      if (get().client.mode === 'demo') { writePersistedDraft(fromSid, ''); if (carriedDraft) writePersistedDraft(toSid, carriedDraft) }
      else if (carriedDraft) onSessionDraftMutated(toSid, 'text')
    },
    applySessionDraftUpdated: (delta: Extract<StreamDeltaEvent, { kind: 'session_draft_updated' }>) => {
      const sid = delta.session_id
      const currentRev = get().draftRevisionBySession[sid] ?? 0
      if (delta.revision != null && delta.revision < currentRev) {
        return
      }
      // Echo filter: ignore updates originated by this window so cursor never jumps.
      if (delta.writer_window_id && delta.writer_window_id === selfWindowId) {
        if (delta.revision != null) setRevision(sid, Math.max(currentRev, delta.revision))
        return
      }
      // Server-side post-send retirement (`cleared === true && !writer_window_id`):
      // advance revision monotonically without clearing active local typing, in-flight sends,
      // or queue dispatches (INV-V44-07).
      if (delta.cleared && !delta.writer_window_id) {
        const nextRev = Math.max(currentRev, delta.revision ?? 0)
        const hasLocalTypedText = (get().draftsBySession[sid] ?? '').length > 0
        if (
          !hasUnsavedLocalDraft(sid) &&
          !inFlightSave.has(sid) &&
          !pendingUserSendSessions.has(sid) &&
          !get().isQueueDispatchInFlight(sid) &&
          !hasLocalTypedText
        ) {
          set((s) => ({
            draftsBySession: { ...s.draftsBySession, [sid]: '' },
            stashedDraftBySession: { ...s.stashedDraftBySession, [sid]: null },
            draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: nextRev },
            draftConflictBySession: { ...s.draftConflictBySession, [sid]: null },
          }) as Partial<T>)
        } else {
          setRevision(sid, nextRev)
        }
        return
      }
      const client = get().client
      if (!hasUnsavedLocalDraft(sid) && !inFlightSave.has(sid)) {
        if (delta.cleared) {
          set((s) => ({
            draftsBySession: { ...s.draftsBySession, [sid]: '' },
            stashedDraftBySession: { ...s.stashedDraftBySession, [sid]: null },
            draftRevisionBySession: {
              ...s.draftRevisionBySession,
              [sid]: Math.max(s.draftRevisionBySession[sid] ?? 0, delta.revision ?? 0),
            },
            draftConflictBySession: { ...s.draftConflictBySession, [sid]: null },
          }) as Partial<T>)
          return
        }
        if (client.mode !== 'demo') {
          void hydrateSessionDraft(sid)
        } else {
          void client.query({ op: 'get_session_draft', session_id: sid }).then((res) => {
            if (get().client !== client || res.op !== 'session_draft' || hasUnsavedLocalDraft(sid)) return
            const d = res.draft ?? null
            const nextRev = Math.max(get().draftRevisionBySession[sid] ?? 0, d?.revision ?? delta.revision ?? 0)
            set((s) => ({
              draftsBySession: { ...s.draftsBySession, [sid]: d?.text ?? '' },
              stashedDraftBySession: { ...s.stashedDraftBySession, [sid]: d?.stashed_text ?? null },
              draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: nextRev },
            }) as Partial<T>)
          }).catch(() => {})
        }
        return
      }
      // Concurrent local edits exist: fetch latest server draft and surface non-destructive merge bar.
      void client.query({ op: 'get_session_draft', session_id: sid }).then((res) => {
        if (get().client !== client || res.op !== 'session_draft') return
        const serverDraft = res.draft ?? null
        setConflict(sid, {
          session_id: sid,
          server_revision: Math.max(serverDraft?.revision ?? 0, delta.revision ?? 0),
          server_text: serverDraft?.text ?? '',
          server_stashed_text: serverDraft?.stashed_text ?? null,
          server_writer_window_id: serverDraft?.writer_window_id ?? delta.writer_window_id ?? '',
          server_updated_at_ms: serverDraft?.updated_at_ms ?? delta.updated_at_ms ?? Date.now(),
        })
      }).catch(() => {})
    },
    resolveDraftConflict: async (sid: SessionId, choice: DraftConflictChoice) => {
      const initialConflict = get().draftConflictBySession[sid]
      if (!initialConflict) return
      clearTimer(sid)
      resaveQueued.delete(sid)
      while (inFlightSave.has(sid)) {
        resaveQueued.delete(sid)
        await inFlightSave.get(sid)?.catch(() => {})
      }
      const conflict = get().draftConflictBySession[sid] ?? initialConflict
      const serverRev: SafeU64 = conflict.server_revision ?? 0
      const serverText = conflict.server_text ?? ''
      const localText = get().draftsBySession[sid] ?? ''

      if (choice === 'use_latest') {
        unsyncedSessions.delete(sid)
        set((s) => ({
          draftsBySession: { ...s.draftsBySession, [sid]: serverText },
          stashedDraftBySession: {
            ...s.stashedDraftBySession,
            [sid]: conflict.server_stashed_text ?? null,
          },
          draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: serverRev },
          draftConflictBySession: { ...s.draftConflictBySession, [sid]: null },
          draftSaveWarningBySession: { ...s.draftSaveWarningBySession, [sid]: null },
        }) as Partial<T>)
        return
      }

      const nextText =
        choice === 'concat_both'
          ? serverText.length > 0 && localText.length > 0
            ? `${serverText}\n\n${localText}`
            : serverText || localText
          : localText

      set((s) => ({
        draftsBySession: { ...s.draftsBySession, [sid]: nextText },
        draftRevisionBySession: { ...s.draftRevisionBySession, [sid]: serverRev },
        draftConflictBySession: { ...s.draftConflictBySession, [sid]: null },
      }) as Partial<T>)
      bumpDirty(sid)
      await dispatchSave(sid)
    },
    resetDraftPersistenceTransient: () => {
      for (const t of timers.values()) clearTimeout(t)
      timers.clear(); dirtyGen.clear(); hydrationSeq.clear(); inFlightSave.clear()
      resaveQueued.clear(); unsyncedSessions.clear(); tombstoneRebased.clear(); pendingUserSendSessions.clear(); sessionEpoch.clear()
      set({
        draftSaveWarningBySession: {},
        draftRevisionBySession: {},
        draftConflictBySession: {},
      } as Partial<T>)
    },
  }
}
