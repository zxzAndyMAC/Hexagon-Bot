// Wave 3.2A / D41 Desktop Shell IPC Helpers & Event Readiness Bridge (frozen R5 contract).
// Keeps `tauriTransport.ts` cohesive and strictly enforces:
// - Zero-arg invokes pass `{}` explicitly
// - `listen('hex://navigate' | 'hex://attachments' | 'hex://media-batch-started')` BEFORE `hex_events_ready({})`
// - `hex_notification_context` omits undefined booleans (NEVER passes `null` for muteTurn / muteNeedsYou)
// - `hex://media-batch-started` consumes ONLY `batch_id` (zero raw paths)
import type { SessionId } from '@hexagon/protocol-ts'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type CliInstallStatus,
  type CliStatusResult,
  type DesktopAttachmentBatch,
  type DesktopAttachmentsHandler,
  type DesktopFileActionArgs,
  type DesktopMediaBatchStartedEvent,
  type DesktopMediaBatchStartedHandler,
  type DesktopNavigateEvent,
  type DesktopNavigateHandler,
  type DesktopNotificationContext,
  type DesktopPickedAttachment,
  type ShellPathStatus,
  type SystemPermissionKind,
  type SystemPermissionRow,
} from './client'
import type { TauriBridge, TauriUnlistenFn } from './tauriTransport'

const VALID_CLI_STATUSES = new Set<CliInstallStatus>(['installed', 'available', 'blocked', 'unavailable'])

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null
}

function isPickedAttachment(v: unknown): v is DesktopPickedAttachment {
  if (!isRecord(v)) return false
  return (
    typeof v.attachment_token === 'string' &&
    (v.asset_kind === 'image' || v.asset_kind === 'document' || v.asset_kind === 'folder') &&
    typeof v.display_name === 'string' &&
    typeof v.mime_type === 'string' &&
    typeof v.byte_len === 'number'
  )
}

function isAttachmentBatch(v: unknown): v is DesktopAttachmentBatch {
  if (!isRecord(v)) return false
  return (
    (v.session_id === null || typeof v.session_id === 'string') &&
    Array.isArray(v.items) &&
    v.items.every(isPickedAttachment) &&
    Array.isArray(v.rejected)
  )
}

function isNavigateEvent(v: unknown): v is DesktopNavigateEvent {
  if (!isRecord(v)) return false
  return (
    (v.target_kind === 'session' || v.target_kind === 'needs_you') &&
    typeof v.target_id === 'string' &&
    v.target_id.length > 0
  )
}

function isMediaBatchStartedEvent(v: unknown): v is DesktopMediaBatchStartedEvent {
  if (!isRecord(v)) return false
  return typeof v.batch_id === 'string' && v.batch_id.length > 0
}

export class TauriDesktopBridge {
  private navigateUnlisten: TauriUnlistenFn | null = null
  private attachmentsUnlisten: TauriUnlistenFn | null = null
  private mediaBatchUnlisten: TauriUnlistenFn | null = null
  private readyPromise: Promise<void> | null = null
  private eventsReadyInvoked = false
  private disposed = false

  private navigateHandler: DesktopNavigateHandler | null = null
  private attachmentsHandler: DesktopAttachmentsHandler | null = null
  private mediaBatchHandler: DesktopMediaBatchStartedHandler | null = null

  private readonly getBridge: () => Promise<TauriBridge>

  constructor(getBridge: () => Promise<TauriBridge>) {
    this.getBridge = getBridge
  }

  setNavigateHandler(handler: DesktopNavigateHandler | null): void {
    this.navigateHandler = handler
  }

  setAttachmentsHandler(handler: DesktopAttachmentsHandler | null): void {
    this.attachmentsHandler = handler
  }

  setMediaBatchStartedHandler(handler: DesktopMediaBatchStartedHandler | null): void {
    this.mediaBatchHandler = handler
  }

  /**
   * Frozen R5 Ordering Invariant:
   * Register `hex://navigate`, `hex://attachments`, and `hex://media-batch-started` listeners FIRST,
   * and ONLY AFTER all listeners resolve invoke idempotent `hex_events_ready({})`.
   */
  async ensureDesktopListenersAndReady(): Promise<void> {
    if (this.disposed) return
    if (this.eventsReadyInvoked && this.navigateUnlisten && this.attachmentsUnlisten && this.mediaBatchUnlisten) {
      return
    }
    if (!this.readyPromise) {
      this.readyPromise = (async () => {
        const bridge = await this.getBridge()
        const [navUnlisten, attUnlisten, batchUnlisten] = await Promise.all([
          this.navigateUnlisten
            ? Promise.resolve(this.navigateUnlisten)
            : bridge.listen<DesktopNavigateEvent>('hex://navigate', (ev) => {
                if (this.disposed) return
                if (isNavigateEvent(ev?.payload)) {
                  void this.navigateHandler?.({
                    target_kind: ev.payload.target_kind,
                    target_id: ev.payload.target_id,
                  })
                }
              }),
          this.attachmentsUnlisten
            ? Promise.resolve(this.attachmentsUnlisten)
            : bridge.listen<DesktopAttachmentBatch>('hex://attachments', (ev) => {
                if (this.disposed) return
                if (isAttachmentBatch(ev?.payload)) {
                  void this.attachmentsHandler?.(ev.payload)
                }
              }),
          this.mediaBatchUnlisten
            ? Promise.resolve(this.mediaBatchUnlisten)
            : bridge.listen<DesktopMediaBatchStartedEvent>('hex://media-batch-started', (ev) => {
                if (this.disposed) return
                // Strictly consume ONLY `batch_id` (zero raw paths / extra fields).
                if (isMediaBatchStartedEvent(ev?.payload)) {
                  this.mediaBatchHandler?.({ batch_id: ev.payload.batch_id })
                }
              }),
        ])
        this.navigateUnlisten = navUnlisten
        this.attachmentsUnlisten = attUnlisten
        this.mediaBatchUnlisten = batchUnlisten
        if (this.disposed) return
        // Call idempotent `hex_events_ready({})` STRICTLY AFTER listeners are attached.
        try {
          await bridge.invoke<void>('hex_events_ready', {})
          this.eventsReadyInvoked = true
        } catch {
          // Older mock bridges in legacy tests may not implement `hex_events_ready`; keep listeners live.
        }
      })()
    }
    try {
      await this.readyPromise
    } finally {
      this.readyPromise = null
    }
  }

  async cliStatus(): Promise<CliStatusResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<{ status?: unknown }>('hex_cli_status', {})
      if (isRecord(res) && typeof res.status === 'string' && VALID_CLI_STATUSES.has(res.status as CliInstallStatus)) {
        return { status: res.status as CliInstallStatus }
      }
      return { status: 'unavailable' }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async installCli(): Promise<CliStatusResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<{ status?: unknown }>('hex_install_cli', {})
      if (isRecord(res) && typeof res.status === 'string' && VALID_CLI_STATUSES.has(res.status as CliInstallStatus)) {
        return { status: res.status as CliInstallStatus }
      }
      return { status: 'unavailable' }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async enableNotifications(): Promise<boolean> {
    const bridge = await this.getBridge()
    try {
      return Boolean(await bridge.invoke<unknown>('hex_enable_notifications', {}))
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async pickComposerAttachments(sessionId: SessionId): Promise<DesktopAttachmentBatch> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('pick_composer_attachments', { sessionId })
      if (!isAttachmentBatch(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed batch returned from pick_composer_attachments',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async pasteComposerImage(sessionId: SessionId): Promise<DesktopAttachmentBatch> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('paste_composer_image', { sessionId })
      if (!isAttachmentBatch(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed batch returned from paste_composer_image',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async pickAvatarImage(): Promise<DesktopPickedAttachment> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('pick_avatar_image', {})
      if (!isPickedAttachment(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed avatar item returned from pick_avatar_image',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async cancelMediaBatch(batchId: string): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_cancel_media_batch', { batchId })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async revealInFinder(args: DesktopFileActionArgs): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('reveal_in_finder', {
        sessionId: args.sessionId,
        scopeId: args.scopeId,
        relPath: args.relPath,
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async openWith(args: DesktopFileActionArgs): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('open_with', {
        sessionId: args.sessionId,
        scopeId: args.scopeId,
        relPath: args.relPath,
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async setNotificationContext(ctx: DesktopNotificationContext): Promise<void> {
    const bridge = await this.getBridge()
    // Frozen R5 contract: `sessionId` is always required; NEVER pass `null` for optional booleans.
    const payload: Record<string, unknown> = { sessionId: ctx.sessionId }
    if (typeof ctx.muteTurn === 'boolean') payload.muteTurn = ctx.muteTurn
    if (typeof ctx.muteNeedsYou === 'boolean') payload.muteNeedsYou = ctx.muteNeedsYou
    try {
      await bridge.invoke<void>('hex_notification_context', payload)
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async getSystemPermissionsStatus(): Promise<SystemPermissionRow[]> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_system_permissions_status', {})
      if (!Array.isArray(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Expected array from hex_system_permissions_status',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res as SystemPermissionRow[]
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async requestSystemPermission(kind: SystemPermissionKind): Promise<SystemPermissionRow> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_request_system_permission', { kind })
      if (!isRecord(res) || typeof res.kind !== 'string' || typeof res.status !== 'string') {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed row returned from hex_request_system_permission',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res as unknown as SystemPermissionRow
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async openSystemPermissionSettings(kind: SystemPermissionKind): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_open_system_permission_settings', { kind })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async getShellPathStatus(): Promise<ShellPathStatus> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_shell_path_status', {})
      if (!isRecord(res) || typeof res.status !== 'string' || typeof res.directory_count !== 'number') {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed status returned from hex_shell_path_status',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      // Strictly project ONLY `{ status, directory_count }`; never leak extra fields.
      return {
        status: res.status as ShellPathStatus['status'],
        directory_count: res.directory_count,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  dispose(): void {
    this.disposed = true
    this.eventsReadyInvoked = false
    if (this.navigateUnlisten) {
      this.navigateUnlisten()
      this.navigateUnlisten = null
    }
    if (this.attachmentsUnlisten) {
      this.attachmentsUnlisten()
      this.attachmentsUnlisten = null
    }
    if (this.mediaBatchUnlisten) {
      this.mediaBatchUnlisten()
      this.mediaBatchUnlisten = null
    }
    this.readyPromise = null
  }
}
