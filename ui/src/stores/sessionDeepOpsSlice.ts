// Wave 3.2B-1 Deep Session Management Store Slice (D40 anti-bloat).
// Wires ForkSession, EditAndRegenerate, RetryLastTurn, DeleteSession, and fail-closed chunked ExportSessionMarkdown.
import {
  MAX_MEDIA_CHUNK_BYTES,
  type AttachmentToken,
  type BotId,
  type ReplyTarget,
  type SafeU64,
  type SessionId,
  type SessionSummary,
  type Sha256Hex,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { revokeAttachmentObjectUrls } from '@/lib/attachments'
import { clearVerifiedFullTextCacheForSession } from './sessionSnapshotLoader'
import { deleteSessionScrollAnchor } from '@/hooks/useStickToBottom'
import { clearPersistedLastActiveSessionIfMatches } from '@/lib/uiLayoutPersistence'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError, ProtocolErrorException } from '@/transport'
import { writeW3Storage } from './storage'
import type { W3Slice, W3SliceHost } from './w3Types'

export const MAX_EXPORT_CHUNKS = 256

export interface ExportedMarkdownResult {
  filename: string
  markdown: string
  sha256: Sha256Hex
}

export interface SessionDeepOpsSlice {
  sessionDeepOpPending: string | null
  exportProgress: { sessionId: SessionId; chunks: number } | null

  forkSession: (sourceSessionId: SessionId, upToSeq: SafeU64, title?: string | null) => Promise<SessionSummary | null>
  editAndRegenerate: (args: {
    sessionId: SessionId
    targetUserSeq: SafeU64
    newText: string
    replyTarget?: ReplyTarget | null
    mentions?: BotId[]
    attachmentTokens?: AttachmentToken[]
  }) => Promise<SessionSummary | null>
  retryLastTurn: (sessionId: SessionId) => Promise<boolean>
  deleteSession: (sessionId: SessionId) => Promise<boolean>
  exportSessionMarkdown: (
    sessionId: SessionId,
    opts?: { includeToolSummaries?: boolean; maxBytes?: SafeU64 },
  ) => Promise<ExportedMarkdownResult>
  downloadSessionMarkdown: (
    sessionId: SessionId,
    opts?: { includeToolSummaries?: boolean },
  ) => Promise<ExportedMarkdownResult | null>
  resetSessionDeepOpsTransient: () => void
}

function makeCommandId(prefix: string): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return `${prefix}-${crypto.randomUUID()}`
  }
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
}

function insertSortedSession(sessions: SessionSummary[], session: SessionSummary): SessionSummary[] {
  const filtered = sessions.filter((s) => s.session_id !== session.session_id)
  return [session, ...filtered].sort((a, b) => b.updated_at_ms - a.updated_at_ms)
}

export function createSessionDeepOpsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): SessionDeepOpsSlice {
  const pushErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code !== 'user_cancelled') {
      get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    }
    return pe
  }

  return {
    sessionDeepOpPending: null,
    exportProgress: null,

    forkSession: async (sourceSessionId, upToSeq, title) => {
      const client = get().client
      set({ sessionDeepOpPending: `fork:${sourceSessionId}` } as Partial<T>)
      try {
        const res = await client.command({
          op: 'fork_session',
          command_id: makeCommandId('fork'),
          source_session_id: sourceSessionId,
          up_to_seq: upToSeq,
          title: title ?? null,
        })
        if (get().client !== client) return null
        if (res.op === 'session_forked') {
          const forked = res.session
          set((s) => ({
            sessions: insertSortedSession(s.sessions, forked),
            activeView: 'chat',
          }) as unknown as Partial<T>)
          await get().selectSession(forked.session_id)
          if (get().client !== client) return null
          get().pushToast({
            tone: 'ok',
            text: i18n.t('sessions.forkSuccess', { title: forked.title }),
          })
          return forked
        }
        return null
      } catch (err) {
        if (get().client === client) pushErr(err)
        return null
      } finally {
        if (get().client === client) {
          set({ sessionDeepOpPending: null } as Partial<T>)
        }
      }
    },

    editAndRegenerate: async ({ sessionId, targetUserSeq, newText, replyTarget, mentions, attachmentTokens }) => {
      const trimmed = newText.trim()
      if (!trimmed) return null
      const client = get().client
      set({ sessionDeepOpPending: `edit:${sessionId}` } as Partial<T>)
      try {
        const res = await client.command({
          op: 'edit_and_regenerate',
          command_id: makeCommandId('edit-regen'),
          session_id: sessionId,
          target_user_seq: targetUserSeq,
          new_text: trimmed,
          reply_target: replyTarget ?? null,
          mentions: mentions ?? [],
          attachment_tokens: attachmentTokens ?? [],
        })
        if (get().client !== client) return null
        if (res.op === 'session_edited_and_regenerated') {
          const branch = res.branch_session
          set((s) => ({
            sessions: insertSortedSession(s.sessions, branch),
            activeView: 'chat',
          }) as unknown as Partial<T>)
          await get().selectSession(branch.session_id)
          if (get().client !== client) return null
          return branch
        }
        return null
      } catch (err) {
        if (get().client === client) pushErr(err)
        return null
      } finally {
        if (get().client === client) {
          set({ sessionDeepOpPending: null } as Partial<T>)
        }
      }
    },

    retryLastTurn: async (sessionId) => {
      const client = get().client
      set({ sessionDeepOpPending: `retry:${sessionId}` } as Partial<T>)
      try {
        const res = await client.command({
          op: 'retry_last_turn',
          command_id: makeCommandId('retry'),
          session_id: sessionId,
        })
        if (get().client !== client) return false
        if (res.op === 'last_turn_retried') {
          set((s) => {
            const nextErrors = { ...(s as unknown as { sessionErrors: Record<string, unknown> }).sessionErrors }
            delete nextErrors[sessionId]
            return {
              sessionErrors: nextErrors,
              sessions: s.sessions.map((x) => (x.session_id === sessionId ? { ...x, is_running: true } : x)),
            } as unknown as Partial<T>
          })
          if (get().activeSessionId === sessionId) {
            await get().refreshSessionSnapshot(sessionId)
          } else {
            await get().selectSession(sessionId)
          }
          if (get().client !== client) return false
          return true
        }
        return false
      } catch (err) {
        if (get().client === client) pushErr(err)
        return false
      } finally {
        if (get().client === client) {
          set({ sessionDeepOpPending: null } as Partial<T>)
        }
      }
    },

    deleteSession: async (sessionId) => {
      const client = get().client
      set({ sessionDeepOpPending: `delete:${sessionId}` } as Partial<T>)
      let detachedActiveSub = false
      try {
        detachedActiveSub = Boolean(await get().detachSessionSubscription?.(sessionId))
        if (get().client !== client) return false
        const res = await client.command({
          op: 'delete_session',
          session_id: sessionId,
        })
        if (get().client !== client) return false
        if (res.op === 'session_deleted') {
          let nextActiveId: SessionId | null = null
          let wasActive = false
          get().clearSessionDraftPersistence(sessionId)
          get().clearCompletedWhileSteering(sessionId)
          clearVerifiedFullTextCacheForSession(sessionId)
          deleteSessionScrollAnchor(sessionId)
          clearPersistedLastActiveSessionIfMatches(sessionId)
          set((s) => {
            const remaining = s.sessions.filter((x) => x.session_id !== sessionId)
            wasActive = s.activeSessionId === sessionId
            nextActiveId = wasActive ? (remaining.find((x) => !x.archived)?.session_id ?? remaining[0]?.session_id ?? null) : s.activeSessionId

            const snapshots = { ...s.snapshots }
            delete snapshots[sessionId]
            const liveTurns = { ...s.liveTurns }
            delete liveTurns[sessionId]
            const rawSessionErrors = (s as unknown as { sessionErrors?: Record<string, unknown> }).sessionErrors ?? {}
            const sessionErrors = { ...rawSessionErrors }
            delete sessionErrors[sessionId]
            const draftsBySession = { ...s.draftsBySession }
            delete draftsBySession[sessionId]
            const pastedSnippetsBySession = { ...s.pastedSnippetsBySession }
            delete pastedSnippetsBySession[sessionId]
            const attachmentsBySession = { ...s.attachmentsBySession }
            delete attachmentsBySession[sessionId]
            const richAttachmentsBySession = { ...s.richAttachmentsBySession }
            revokeAttachmentObjectUrls(richAttachmentsBySession[sessionId])
            delete richAttachmentsBySession[sessionId]
            const replyToBySession = { ...s.replyToBySession }
            delete replyToBySession[sessionId]
            const permissionModeBySession = { ...s.permissionModeBySession }
            delete permissionModeBySession[sessionId]
            const queuedMessagesBySession = { ...s.queuedMessagesBySession }
            delete queuedMessagesBySession[sessionId]
            const lastSteerOutcomeBySession = { ...s.lastSteerOutcomeBySession }
            delete lastSteerOutcomeBySession[sessionId]
            const steeringInFlightBySession = { ...s.steeringInFlightBySession }
            delete steeringInFlightBySession[sessionId]
            const pendingDiffAnnotationsBySession = { ...s.pendingDiffAnnotationsBySession }
            delete pendingDiffAnnotationsBySession[sessionId]
            const revertingHunkBySession = { ...s.revertingHunkBySession }
            delete revertingHunkBySession[sessionId]
            const turnDiffBySession = { ...s.turnDiffBySession }
            delete turnDiffBySession[sessionId]
            const stashedDraftBySession = { ...s.stashedDraftBySession }
            delete stashedDraftBySession[sessionId]
            const draftSaveWarningBySession = { ...s.draftSaveWarningBySession }
            delete draftSaveWarningBySession[sessionId]
            const workspacePolicyBySession = { ...s.workspacePolicyBySession }
            delete workspacePolicyBySession[sessionId]
            const workspacePolicyLoadingBySession = { ...s.workspacePolicyLoadingBySession }
            delete workspacePolicyLoadingBySession[sessionId]
            const workspacePolicyErrorBySession = { ...s.workspacePolicyErrorBySession }
            delete workspacePolicyErrorBySession[sessionId]
            const highlightedMessageSeq =
              s.highlightedMessageSeq?.sessionId === sessionId ? null : s.highlightedMessageSeq
            const splitPaneSessionIds = s.splitPaneSessionIds.filter((id) => id !== sessionId)
            writeW3Storage('splitPaneSessionIds', splitPaneSessionIds)
            const pinnedSessionIds = s.pinnedSessionIds.filter((id) => id !== sessionId)
            writeW3Storage('pinnedSessionIds', pinnedSessionIds)

            return {
              sessions: remaining,
              archivedSessions: s.archivedSessions.filter((x) => x.session_id !== sessionId),
              activeSessionId: nextActiveId,
              snapshots,
              liveTurns,
              sessionErrors,
              draftsBySession,
              pastedSnippetsBySession,
              attachmentsBySession,
              richAttachmentsBySession,
              replyToBySession,
              permissionModeBySession,
              queuedMessagesBySession,
              lastSteerOutcomeBySession,
              steeringInFlightBySession,
              pendingDiffAnnotationsBySession,
              revertingHunkBySession,
              turnDiffBySession,
              stashedDraftBySession,
              draftSaveWarningBySession,
              workspacePolicyBySession,
              workspacePolicyLoadingBySession,
              workspacePolicyErrorBySession,
              highlightedMessageSeq,
              splitPaneSessionIds,
              pinnedSessionIds,
            } as unknown as Partial<T>
          })
          if (wasActive && nextActiveId) {
            await get().selectSession(nextActiveId)
            if (get().client !== client) return false
          }
          get().pushToast({ tone: 'ok', text: i18n.t('sessions.deleteSuccess') })
          return true
        }
        if (detachedActiveSub && get().client === client && get().activeSessionId === sessionId) {
          await get().selectSession(sessionId).catch(() => {})
        }
        return false
      } catch (err) {
        if (detachedActiveSub && get().client === client && get().activeSessionId === sessionId) {
          await get().selectSession(sessionId).catch(() => {})
        }
        if (get().client === client) pushErr(err)
        return false
      } finally {
        if (get().client === client) {
          set({ sessionDeepOpPending: null } as Partial<T>)
        }
      }
    },

    exportSessionMarkdown: async (sessionId, opts) => {
      const client = get().client
      const chunks: string[] = []
      let currentOffset = 0
      let expectedSha: Sha256Hex | null = null
      let suggestedFilename = `${sessionId}.md`
      const maxBytes = opts?.maxBytes ?? MAX_MEDIA_CHUNK_BYTES

      set({ exportProgress: { sessionId, chunks: 0 } } as Partial<T>)
      try {
        for (let chunkIdx = 0; chunkIdx < MAX_EXPORT_CHUNKS; chunkIdx += 1) {
          const res = await client.query({
            op: 'export_session_markdown',
            session_id: sessionId,
            include_tool_summaries: opts?.includeToolSummaries ?? false,
            offset: currentOffset,
            max_bytes: maxBytes,
          })
          if (get().client !== client) {
            throw new Error(i18n.t('sessions.exportStalledError'))
          }
          if (res.op !== 'session_markdown_chunk') {
            throw new Error('Unexpected response for export_session_markdown')
          }
          if (expectedSha === null) {
            expectedSha = res.content_sha256
            suggestedFilename = res.suggested_filename || suggestedFilename
          } else if (res.content_sha256 !== expectedSha) {
            throw new Error(i18n.t('sessions.exportIntegrityError'))
          }

          chunks.push(res.markdown_chunk)
          set({ exportProgress: { sessionId, chunks: chunkIdx + 1 } } as Partial<T>)

          if (res.done) {
            return {
              filename: suggestedFilename,
              markdown: chunks.join(''),
              sha256: expectedSha,
            }
          }

          // Strict fail-closed infinite-loop guard: non-done chunk MUST carry bytes AND strictly advance offset.
          const nextOffset = res.next_offset != null ? Number(res.next_offset) : NaN
          if (res.markdown_chunk.length === 0 || !Number.isFinite(nextOffset) || nextOffset <= currentOffset) {
            throw new Error(i18n.t('sessions.exportStalledError'))
          }
          currentOffset = nextOffset
        }
        throw new Error(i18n.t('sessions.exportTooLargeError'))
      } finally {
        if (get().client === client) {
          set({ exportProgress: null } as Partial<T>)
        }
      }
    },

    downloadSessionMarkdown: async (sessionId, opts) => {
      const client = get().client
      try {
        const exported = await get().exportSessionMarkdown(sessionId, opts)
        if (get().client !== client) return null
        if (client.mode === 'tauri') {
          if (!client.exportArtifact) {
            pushErr(
              new ProtocolErrorException({
                code: 'unsupported',
                message: i18n.t('artifacts.exportBridgeUnavailable'),
                retryable: false,
                recovery_action: { kind: 'none' },
              }),
            )
            return null
          }
          const res = await client.exportArtifact({
            kind: 'md',
            filenameSuggested: exported.filename,
            content: exported.markdown,
            encoding: 'utf8',
          })
          if (get().client !== client) return null
          if (!res.saved) return null
          const savedFilename = res.file_name?.trim() || exported.filename
          get().pushToast({
            tone: 'ok',
            text: i18n.t('sessions.exportSuccess', { filename: savedFilename }),
          })
          return exported
        }
        if (typeof document !== 'undefined' && typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function') {
          const blob = new Blob([exported.markdown], { type: 'text/markdown;charset=utf-8' })
          const url = URL.createObjectURL(blob)
          try {
            const a = document.createElement('a')
            a.href = url
            a.download = exported.filename
            a.style.display = 'none'
            document.body.appendChild(a)
            a.click()
            a.remove()
          } finally {
            setTimeout(() => URL.revokeObjectURL(url), 1_000)
          }
        }
        get().pushToast({
          tone: 'ok',
          text: i18n.t('sessions.exportSuccess', { filename: exported.filename }),
        })
        return exported
      } catch (err) {
        if (get().client === client) pushErr(err)
        return null
      }
    },

    resetSessionDeepOpsTransient: () => {
      set({ sessionDeepOpPending: null, exportProgress: null } as Partial<T>)
    },
  }
}
