// Wave 3.3B DemoTransport controller (<= 260L):
// Implements `get_session_draft` / `save_session_draft` with 48 KiB budget, anti-oracle retained ID guard,
// one-time `attachment_tokens` materialization & `resend_token` renewal, plus W33B test fixture helpers.
import {
  isValidSha256Hex, MAX_SESSION_DRAFT_ATTACHMENTS, MAX_SESSION_DRAFT_COMBINED_BYTES,
  MAX_SESSION_DRAFT_STASHED_BYTES, MAX_SESSION_DRAFT_TEXT_BYTES, MAX_SESSION_DRAFT_TOKEN_BYTES,
  type AttachmentToken, type CanonicalSessionSnapshot, type CommandRequest, type CommandResponse,
  type GuardianReviewSource, type GuardianVerdictKind, type McpServerId, type McpServerSummary,
  type MessageAttachment, type QueryRequest, type QueryResponse, type SessionDraft,
  type SessionDraftAttachment, type SessionId,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException } from './client'
import { demoSha256Hex } from './demoW3Seed'
import type { DemoStagedTokenRecord } from './demoW3Shell'

const utf8Encoder = new TextEncoder()
const utf8Bytes = (s: string) => utf8Encoder.encode(s).length

function hasIllegalDraftControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function hasAnyControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function fail(code: 'validation_failed' | 'unauthorized', message: string): never {
  throw new ProtocolErrorException({ code, message, retryable: false, recovery_action: { kind: 'none' } })
}

export interface DemoW33bHost {
  sessions: Map<SessionId, CanonicalSessionSnapshot>
  mcpServers: McpServerSummary[]
  stagedTokens: Map<AttachmentToken, DemoStagedTokenRecord>
  nextId: (prefix: string) => string
  nowMs: () => number
  requireSession: (id: SessionId) => CanonicalSessionSnapshot
}

export function applyDemoMcpLazyDefaults(mcpServers: McpServerSummary[]): void {
  const gh = mcpServers.find((s) => s.server_id === 'mcp-github')
  if (gh && gh.lazy_search_active === undefined) {
    gh.lazy_search_active = true
    gh.exposed_schema_bytes = 1_126
  }
}

export class DemoW33bController {
  readonly sessionDrafts = new Map<SessionId, SessionDraft>()
  private readonly resendTokens = new Map<AttachmentToken, { sessionId: SessionId; attachment: SessionDraftAttachment }>()
  private readonly host: DemoW33bHost

  constructor(host: DemoW33bHost) {
    this.host = host
    applyDemoMcpLazyDefaults(host.mcpServers)
  }

  private clearSessionResendTokens(sessionId: SessionId): void {
    for (const [tok, entry] of this.resendTokens.entries()) {
      if (entry.sessionId === sessionId) this.resendTokens.delete(tok)
    }
  }

  onSessionMessageSent(sessionId: SessionId): void {
    this.sessionDrafts.delete(sessionId)
    this.clearSessionResendTokens(sessionId)
  }

  onSessionDeleted(sessionId: SessionId): void {
    this.sessionDrafts.delete(sessionId)
    this.clearSessionResendTokens(sessionId)
  }

  consumeResendToken(sessionId: SessionId, token: AttachmentToken): MessageAttachment | null {
    const entry = this.resendTokens.get(token)
    if (!entry || entry.sessionId !== sessionId || entry.attachment.missing) return null
    this.resendTokens.delete(token)
    const a = entry.attachment
    return {
      kind: 'staged_asset',
      attachment_id: a.attachment_id,
      asset_kind: a.asset_kind,
      display_name: a.display_name,
      mime_type: a.mime_type,
      byte_len: a.byte_len,
      width: a.width ?? null,
      height: a.height ?? null,
      preview_hash: a.preview_hash ?? null,
      folder_file_count: a.folder_file_count ?? null,
      folder_truncated: Boolean(a.folder_truncated),
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    if (req.op !== 'get_session_draft') return null
    this.host.requireSession(req.session_id)
    const draft = this.sessionDrafts.get(req.session_id)
    if (!draft) return { op: 'session_draft', draft: null }
    this.clearSessionResendTokens(req.session_id)
    const hydratedAttachments: SessionDraftAttachment[] = (draft.attachments ?? []).map((att) => {
      if (att.missing) return { ...att, missing: true, resend_token: null }
      const resendToken = this.host.nextId('draft-resend')
      this.resendTokens.set(resendToken, { sessionId: req.session_id, attachment: { ...att } })
      return { ...att, missing: false, resend_token: resendToken }
    })
    return {
      op: 'session_draft',
      draft: { ...draft, attachments: hydratedAttachments },
    }
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    if (req.op !== 'save_session_draft') return null
    this.host.requireSession(req.session_id)
    const ts = this.host.nowMs()
    const textBytes = utf8Bytes(req.text)
    if (textBytes > MAX_SESSION_DRAFT_TEXT_BYTES || hasIllegalDraftControlChar(req.text)) {
      fail('validation_failed', `Invalid save_session_draft.text (max ${MAX_SESSION_DRAFT_TEXT_BYTES} B)`)
    }
    const stashed = req.stashed_text ?? null
    const stashedBytes = stashed !== null ? utf8Bytes(stashed) : 0
    if (stashed !== null && (stashedBytes > MAX_SESSION_DRAFT_STASHED_BYTES || hasIllegalDraftControlChar(stashed))) {
      fail('validation_failed', `Invalid save_session_draft.stashed_text (max ${MAX_SESSION_DRAFT_STASHED_BYTES} B)`)
    }
    if (textBytes + stashedBytes > MAX_SESSION_DRAFT_COMBINED_BYTES) {
      fail('validation_failed', `save_session_draft combined text exceeds ${MAX_SESSION_DRAFT_COMBINED_BYTES} B`)
    }
    const tokens = req.attachment_tokens ?? []
    const retainedIds = req.retained_attachment_ids ?? []
    if (tokens.length + retainedIds.length > MAX_SESSION_DRAFT_ATTACHMENTS) {
      fail('validation_failed', `save_session_draft exceeds max ${MAX_SESSION_DRAFT_ATTACHMENTS} attachments`)
    }

    const existing = this.sessionDrafts.get(req.session_id)
    const existingById = new Map((existing?.attachments ?? []).map((a) => [a.attachment_id, a]))
    const finalAttachments: SessionDraftAttachment[] = []
    const seenIds = new Set<string>()

    for (const id of retainedIds) {
      if (!isValidSha256Hex(id)) fail('validation_failed', `Invalid retained_attachment_id: ${id}`)
      const prev = existingById.get(id)
      if (!prev) fail('unauthorized', `retained_attachment_id ${id} is not owned by session ${req.session_id}`)
      if (!seenIds.has(id)) {
        seenIds.add(id)
        finalAttachments.push({ ...prev, resend_token: null })
      }
    }

    for (const tok of tokens) {
      if (tok.trim().length === 0 || utf8Bytes(tok) > MAX_SESSION_DRAFT_TOKEN_BYTES || hasAnyControlChar(tok)) {
        fail('validation_failed', 'Invalid save_session_draft.attachment_tokens entry')
      }
      const staged = this.host.stagedTokens.get(tok)
      if (!staged || staged.purpose !== 'composer_attachment' || (staged.sessionId && staged.sessionId !== req.session_id)) {
        fail('validation_failed', `Invalid or expired attachment token: ${tok}`)
      }
      this.host.stagedTokens.delete(tok)
      const attachmentId = demoSha256Hex(`draft:${req.session_id}:${staged.displayName}:${staged.byteLen}:${tok}`)
      if (!seenIds.has(attachmentId)) {
        seenIds.add(attachmentId)
        finalAttachments.push({
          attachment_id: attachmentId,
          asset_kind: staged.assetKind,
          display_name: staged.displayName,
          mime_type: staged.mimeType,
          byte_len: staged.byteLen,
          preview_hash: staged.previewHash ?? null,
          folder_truncated: false,
          missing: false,
          resend_token: null,
        })
      }
    }

    const emptyStashed = stashed === null || stashed.length === 0
    if (req.text.length === 0 && emptyStashed && finalAttachments.length === 0) {
      this.sessionDrafts.delete(req.session_id)
      this.clearSessionResendTokens(req.session_id)
      return { op: 'session_draft_saved', session_id: req.session_id, updated_at_ms: ts, attachment_count: 0, cleared: true }
    }

    this.sessionDrafts.set(req.session_id, {
      session_id: req.session_id,
      text: req.text,
      stashed_text: emptyStashed ? null : stashed,
      attachments: finalAttachments,
      updated_at_ms: ts,
    })
    return {
      op: 'session_draft_saved',
      session_id: req.session_id,
      updated_at_ms: ts,
      attachment_count: finalAttachments.length,
      cleared: false,
    }
  }

  // --- Deterministic W33B Test Fixture Helpers ---

  seedDemoSessionDraft(draft: SessionDraft): void {
    this.sessionDrafts.set(draft.session_id, {
      ...draft,
      attachments: (draft.attachments ?? []).map((a) => ({ ...a, resend_token: null })),
    })
  }

  setDemoDraftAttachmentMissing(sessionId: SessionId, attachmentId: string, missing: boolean): void {
    const draft = this.sessionDrafts.get(sessionId)
    if (!draft) return
    draft.attachments = (draft.attachments ?? []).map((a) =>
      a.attachment_id === attachmentId ? { ...a, missing, resend_token: missing ? null : a.resend_token } : a,
    )
  }

  seedDemoMcpLazyState(serverId: McpServerId, lazySearchActive: boolean, exposedSchemaBytes: number | null): void {
    const srv = this.host.mcpServers.find((s) => s.server_id === serverId)
    if (srv) {
      srv.lazy_search_active = lazySearchActive
      srv.exposed_schema_bytes = exposedSchemaBytes
    }
  }

  seedDemoApprovalGuardian(
    sessionId: SessionId,
    approvalId: string,
    guardian: { verdict?: GuardianVerdictKind | null; source?: GuardianReviewSource | null; riskNote?: string | null },
  ): void {
    const snap = this.host.sessions.get(sessionId)
    if (!snap) return
    for (const entry of snap.entries) {
      if (entry.kind.kind !== 'assistant_message') continue
      for (const rec of entry.kind.tool_receipts) {
        if (rec.payload?.kind === 'approval' && rec.payload.approval_id === approvalId) {
          rec.payload = {
            ...rec.payload,
            guardian_verdict: guardian.verdict ?? null,
            guardian_source: guardian.source ?? null,
            guardian_risk_note: guardian.riskNote ?? null,
          }
        }
      }
    }
  }
}
