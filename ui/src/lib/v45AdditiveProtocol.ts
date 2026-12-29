// Parallel V45 additive protocol bridge (PROTOCOL_VERSION = 1, #[serde(default)]-aligned).
// Zero `any`, <= 80 L, byte-for-byte aligned with V45-BACKEND Rust & bindings.ts additions.
import type {
  BotId,
  BrowserStatusEvent,
  CommandRequest,
  CommandResponse,
  DraftConflict,
  SafeU64,
  SessionDraft,
  SessionId,
} from '@hexagon/protocol-ts'
import { normalizeProtocolError, type HexClient } from '@/transport/client'

export const MAX_SESSION_DRAFT_QUEUED_MESSAGES = 16 as const
export const MAX_QUEUED_MESSAGE_TEXT_BYTES = 16 * 1024
export const MAX_QUEUED_MESSAGE_MENTIONS = 16 as const
export const MAX_QUEUED_MESSAGE_ID_BYTES = 64 as const

export interface PersistedQueuedMessageCompat {
  id: string
  text: string
  mentions: BotId[]
  created_at_ms: SafeU64
}

export type SessionDraftV45 = SessionDraft & {
  queued_messages?: PersistedQueuedMessageCompat[]
}

export type DraftConflictV45 = DraftConflict & {
  server_queued_messages?: PersistedQueuedMessageCompat[]
}

export type SaveSessionDraftCommandV45 = Extract<CommandRequest, { op: 'save_session_draft' }> & {
  queued_messages?: PersistedQueuedMessageCompat[]
}

export type SendMessageCommandV45 = Extract<CommandRequest, { op: 'send_message' }> & {
  retire_queued_item_id?: string | null
}

export type BrowserStatusEventV45 = BrowserStatusEvent & {
  screencast_active?: boolean | null
}

export interface SetBrowserScreencastCommandV45 {
  op: 'set_browser_screencast'
  session_id: SessionId
  active: boolean
}

export interface BrowserScreencastUpdatedResponseV45 {
  op: 'browser_screencast_updated'
  session_id: SessionId
  active: boolean
}

export async function setBrowserScreencast(
  client: HexClient,
  sessionId: SessionId,
  active: boolean,
): Promise<{ supported: boolean; active: boolean; conflict?: boolean; errorCode?: string }> {
  const req: SetBrowserScreencastCommandV45 = {
    op: 'set_browser_screencast',
    session_id: sessionId,
    active,
  }
  try {
    const res = (await client.command(req as unknown as CommandRequest)) as
      | CommandResponse
      | BrowserScreencastUpdatedResponseV45
    if (res.op === 'browser_screencast_updated') {
      return { supported: true, active: res.active }
    }
    return { supported: false, active }
  } catch (err) {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'conflict' || pe.code === 'stale_attempt_epoch') {
      return { supported: true, active: !active, conflict: true, errorCode: pe.code }
    }
    if (pe.code === 'unsupported') {
      return { supported: false, active }
    }
    return { supported: false, active, errorCode: pe.code }
  }
}
