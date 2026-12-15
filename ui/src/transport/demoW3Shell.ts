// Deterministic Wave 3.2A / D41 desktop shell defaults & staged-token helper for DemoW3Controller.
import {
  DEFAULT_MAX_TOOL_STEPS_PER_TURN,
  type AppSettings,
  type AttachmentToken,
  type MessageAttachment,
  type SessionId,
  type Sha256Hex,
} from '@hexagon/protocol-ts'
import {
  ProtocolErrorException,
  type DesktopAttachmentBatch,
  type DesktopFileActionArgs,
  type DesktopNotificationContext,
  type DesktopPickedAttachment,
  type ShellPathStatus,
  type SystemPermissionKind,
  type SystemPermissionRow,
} from './client'
import { demoSha256Hex } from './demoW3Seed'

export interface DemoStagedTokenRecord {
  token: AttachmentToken
  purpose: 'composer_attachment' | 'avatar_upload'
  sessionId: SessionId | null
  assetKind: 'image' | 'document' | 'folder'
  displayName: string
  mimeType: string
  byteLen: number
  previewHash?: Sha256Hex | null
  bytes: Uint8Array
}

export function makeDefaultAppSettings(): AppSettings {
  return {
    default_autonomy_tier: 'l1',
    apfs_external_cache_enabled: false,
    require_hook_sha256_verification: true,
    anti_poisoning_guard_enabled: true,
    update_check_cadence: 'daily',
    low_battery_guard_enabled: true,
    completion_sound_enabled: true,
    default_auto_compact_threshold_pct: 80,
    image_generation_route: null,
    send_shortcut_mode: 'enter',
    spend_guardrails: {
      daily_warn_micro_usd: 5_000_000,
      daily_hard_cap_micro_usd: 20_000_000,
      monthly_hard_cap_micro_usd: 200_000_000,
      max_tool_steps_per_turn: DEFAULT_MAX_TOOL_STEPS_PER_TURN,
      group_loop_breaker_enabled: true,
    },
    close_to_tray: true,
    launch_at_login: false,
    preferred_editor: 'cursor',
    preferred_terminal: 'ghostty',
  }
}

export function makeDefaultSystemPermissions(): SystemPermissionRow[] {
  return [
    { kind: 'accessibility', purpose: 'Control windows and focus for desktop automation', status: 'granted' },
    { kind: 'screen_recording', purpose: 'Capture built-in preview frames and visual annotations', status: 'granted' },
    { kind: 'microphone', purpose: 'Voice input dictation in chat composer', status: 'not_determined' },
    { kind: 'notifications', purpose: 'Desktop alerts for Needs You and completed turns', status: 'granted' },
    { kind: 'automation', purpose: 'Coordinate Finder and external editor handoffs', status: 'not_determined' },
    { kind: 'camera', purpose: 'Optional on-demand camera capture', status: 'not_determined' },
  ]
}

export interface DemoShellTokenHost {
  nextId: (prefix: string) => string
  demoPngBytes: Uint8Array
  stagedTokens: Map<AttachmentToken, DemoStagedTokenRecord>
  previewBlobs: Map<Sha256Hex, { mimeType: string; bytes: Uint8Array }>
}

export function demoPickComposerAttachments(host: DemoShellTokenHost, sessionId: SessionId): DesktopAttachmentBatch {
  const token = host.nextId('att-tok')
  const rec: DemoStagedTokenRecord = {
    token,
    purpose: 'composer_attachment',
    sessionId,
    assetKind: 'document',
    displayName: 'architecture-notes.md',
    mimeType: 'text/markdown',
    byteLen: 4096,
    previewHash: null,
    bytes: new TextEncoder().encode('# Architecture Notes\n'),
  }
  host.stagedTokens.set(token, rec)
  return {
    session_id: sessionId,
    items: [
      {
        attachment_token: token,
        asset_kind: rec.assetKind,
        display_name: rec.displayName,
        mime_type: rec.mimeType,
        byte_len: rec.byteLen,
      },
    ],
    rejected: [],
  }
}

export function demoPasteComposerImage(host: DemoShellTokenHost, sessionId: SessionId): DesktopAttachmentBatch {
  const token = host.nextId('paste-tok')
  const previewHash = demoSha256Hex(`preview:${token}`)
  host.previewBlobs.set(previewHash, { mimeType: 'image/png', bytes: host.demoPngBytes })
  const rec: DemoStagedTokenRecord = {
    token,
    purpose: 'composer_attachment',
    sessionId,
    assetKind: 'image',
    displayName: 'clipboard-capture.png',
    mimeType: 'image/png',
    byteLen: host.demoPngBytes.length,
    previewHash,
    bytes: host.demoPngBytes,
  }
  host.stagedTokens.set(token, rec)
  return {
    session_id: sessionId,
    items: [
      {
        attachment_token: token,
        asset_kind: 'image',
        display_name: rec.displayName,
        mime_type: rec.mimeType,
        byte_len: rec.byteLen,
      },
    ],
    rejected: [],
  }
}

export function demoPickAvatarImage(host: DemoShellTokenHost): DesktopPickedAttachment {
  const token = host.nextId('avatar-tok')
  const rec: DemoStagedTokenRecord = {
    token,
    purpose: 'avatar_upload',
    sessionId: null,
    assetKind: 'image',
    displayName: 'custom-avatar.png',
    mimeType: 'image/png',
    byteLen: host.demoPngBytes.length,
    previewHash: null,
    bytes: host.demoPngBytes,
  }
  host.stagedTokens.set(token, rec)
  return {
    attachment_token: token,
    asset_kind: 'image',
    display_name: rec.displayName,
    mime_type: rec.mimeType,
    byte_len: rec.byteLen,
  }
}

export function demoConsumeComposerTokens(
  host: DemoShellTokenHost,
  sessionId: SessionId,
  tokens: AttachmentToken[],
): MessageAttachment[] {
  const out: MessageAttachment[] = []
  for (const token of tokens) {
    const rec = host.stagedTokens.get(token)
    if (!rec || rec.purpose !== 'composer_attachment' || (rec.sessionId && rec.sessionId !== sessionId)) {
      throw new ProtocolErrorException({
        code: 'validation_failed',
        message: `Invalid or expired composer attachment token: ${token}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    host.stagedTokens.delete(token)
    out.push({
      kind: 'staged_asset',
      attachment_id: host.nextId('asset'),
      asset_kind: rec.assetKind,
      display_name: rec.displayName,
      mime_type: rec.mimeType,
      byte_len: rec.byteLen,
      preview_hash: rec.previewHash ?? null,
    })
  }
  return out
}

export function demoRequestSystemPermission(
  rows: SystemPermissionRow[],
  kind: SystemPermissionKind,
): SystemPermissionRow {
  const row = rows.find((r) => r.kind === kind)
  if (!row) {
    throw new ProtocolErrorException({
      code: 'validation_failed',
      message: `Unknown permission kind: ${kind}`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  if (row.status === 'not_determined') {
    row.status = 'granted'
  }
  return { ...row }
}

export type { DesktopFileActionArgs, DesktopNotificationContext, ShellPathStatus }
