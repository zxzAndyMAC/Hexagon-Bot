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

export interface DemoWorkspaceFileRecord {
  rel_path: string
  content_utf8: string
  sha256: string
  git_status?: string | null
}

export function demoListWorkspaceFiles(
  files: DemoWorkspaceFileRecord[],
  scopeId: string,
  relDir?: string | null,
  maxEntries?: number | null,
) {
  const prefix = relDir ? `${relDir.replace(/\/+$/, '')}/` : ''
  const seenDirs = new Set<string>()
  const entries: { rel_path: string; name: string; is_dir: boolean; size_bytes: number | null; git_status: string | null }[] = []
  for (const f of files) {
    if (prefix && !f.rel_path.startsWith(prefix)) continue
    const rest = prefix ? f.rel_path.slice(prefix.length) : f.rel_path
    const slash = rest.indexOf('/')
    if (slash >= 0) {
      const dirName = rest.slice(0, slash)
      const dirRel = prefix ? `${prefix}${dirName}` : dirName
      if (!seenDirs.has(dirRel)) {
        seenDirs.add(dirRel)
        entries.push({ rel_path: dirRel, name: dirName, is_dir: true, size_bytes: null, git_status: null })
      }
    } else {
      entries.push({
        rel_path: f.rel_path,
        name: rest,
        is_dir: false,
        size_bytes: f.content_utf8.length,
        git_status: f.git_status ?? null,
      })
    }
  }
  return {
    op: 'workspace_files' as const,
    scope_id: scopeId,
    entries: maxEntries ? entries.slice(0, maxEntries) : entries,
  }
}

export function demoReadWorkspaceFile(files: DemoWorkspaceFileRecord[], relPath: string, maxBytes?: number | null) {
  const found = files.find((f) => f.rel_path === relPath)
  if (!found) {
    throw new ProtocolErrorException({
      code: 'not_found',
      message: `Workspace file ${relPath} not found`,
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  const limit = maxBytes ?? 48 * 1024
  const truncated = found.content_utf8.length > limit
  return {
    op: 'workspace_file_content' as const,
    file: {
      rel_path: found.rel_path,
      content_utf8: truncated ? found.content_utf8.slice(0, limit) : found.content_utf8,
      sha256: found.sha256,
      size_bytes: found.content_utf8.length,
      truncated,
    },
  }
}

export function demoWriteWorkspaceFile(
  files: DemoWorkspaceFileRecord[],
  relPath: string,
  contentUtf8: string,
  expectedSha256?: string | null,
) {
  const existing = files.find((f) => f.rel_path === relPath)
  if (existing && expectedSha256 && existing.sha256 !== expectedSha256) {
    throw new ProtocolErrorException({
      code: 'conflict',
      message: 'File was modified externally on disk (SHA-256 mismatch)',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
  }
  const nextSha = demoSha256Hex(contentUtf8)
  if (existing) {
    existing.content_utf8 = contentUtf8
    existing.sha256 = nextSha
    existing.git_status = 'M'
  } else {
    files.push({ rel_path: relPath, content_utf8: contentUtf8, sha256: nextSha, git_status: 'A' })
  }
  return {
    op: 'workspace_file_written' as const,
    result: { rel_path: relPath, sha256: nextSha, bytes_written: contentUtf8.length },
  }
}

export type { DesktopFileActionArgs, DesktopNotificationContext, ShellPathStatus }
