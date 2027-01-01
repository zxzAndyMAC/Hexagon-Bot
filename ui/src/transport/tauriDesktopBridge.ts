// Wave 3.2A / D41 Desktop Shell IPC Helpers & Event Readiness Bridge (frozen R5 contract).
// Keeps `tauriTransport.ts` cohesive and strictly enforces:
// - Zero-arg invokes pass `{}` explicitly
// - `listen('hex://navigate' | 'hex://attachments' | 'hex://media-batch-started')` BEFORE `hex_events_ready({})`
// - `hex_notification_context` omits undefined booleans (NEVER passes `null` for muteTurn / muteNeedsYou)
// - `hex://media-batch-started` consumes ONLY `batch_id` (zero raw paths)
import {
  MAX_VOICE_TTS_EVENT_BYTES,
  type SessionId,
  type SpeechCredentialProvider,
  type SpeechDiagnosticCode,
  type SttEngineId,
  type VoiceTranscriptionResult,
} from '@hexagon/protocol-ts'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type ApplyAppUpdateRestartArgs,
  type ApplyAppUpdateRestartOutcome,
  type BackendLoginEventHandlers,
  type BackendLoginExitEvent,
  type BackendLoginExitReason,
  type BackendLoginOutputEvent,
  type BackendLoginSession,
  type CliDriftStatus,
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
  type ExportArtifactArgs,
  type ExportArtifactResult,
  type LocalPreviewFileContext,
  type LocalPreviewFileResult,
  type RestartDaemonResult,
  type ShellPathStatus,
  type SpeechEnrollArgs,
  type SpeechEnrollResult,
  type StagedArtifactPreview,
  type SystemPermissionKind,
  type SystemPermissionRow,
  type ThirdPartyNotices,
  type VoiceBargeInInterruptAck,
  type VoiceBargeInInterruptArgs,
  type VoiceCaptureStarted,
  type VoiceLevelEvent,
  type VoiceLevelHandler,
  type VoiceStopAndTranscribeArgs,
  type VoiceTtsPlaybackState,
  type VoiceTtsStateEvent,
  type VoiceTtsStateHandler,
} from './client'
import type { TauriBridge, TauriUnlistenFn } from './tauriTransport'

const VALID_CLI_STATUSES = new Set<CliInstallStatus>(['installed', 'available', 'blocked', 'unavailable'])
const VALID_CLI_DRIFT_STATUSES = new Set<CliDriftStatus>([
  'not_installed',
  'current',
  'stale_target',
  'missing_bundled_binary',
])

function parseCliStatusResult(res: unknown): CliStatusResult {
  if (!isRecord(res) || typeof res.status !== 'string' || !VALID_CLI_STATUSES.has(res.status as CliInstallStatus)) {
    return { status: 'unavailable' }
  }
  const out: CliStatusResult = { status: res.status as CliInstallStatus }
  if (typeof res.drift_status === 'string' && VALID_CLI_DRIFT_STATUSES.has(res.drift_status as CliDriftStatus)) {
    out.drift_status = res.drift_status as CliDriftStatus
  }
  if (typeof res.bundled_path === 'string' || res.bundled_path === null) {
    out.bundled_path = res.bundled_path
  }
  if (typeof res.installed_target === 'string' || res.installed_target === null) {
    out.installed_target = res.installed_target
  }
  if (typeof res.manual_command === 'string' || res.manual_command === null) {
    out.manual_command = res.manual_command
  }
  if (typeof res.ephemeral_bundle === 'boolean' || res.ephemeral_bundle === null) {
    out.ephemeral_bundle = res.ephemeral_bundle
  }
  if (typeof res.on_path === 'boolean' || res.on_path === null) {
    out.on_path = res.on_path
  }
  return out
}
const VALID_LOGIN_EXIT_REASONS = new Set<BackendLoginExitReason>(['eof', 'closed', 'timeout', 'error'])
const VALID_STT_ENGINES = new Set<SttEngineId>([
  'sense_voice_small_local',
  'whisper_large_v3_turbo_local',
  'apple_speech_analyzer',
  'groq_whisper_turbo',
  'bailian_asr',
  'open_ai_transcribe',
  'doubao_asr',
])
const VALID_TTS_PLAYBACK_STATES = new Set<VoiceTtsPlaybackState>([
  'idle',
  'playing',
  'interrupted',
  'completed',
  'fallback_local',
  'error',
])
const VALID_SPEECH_PROVIDERS = new Set<SpeechCredentialProvider>([
  'doubao_speech',
  'groq_stt',
  'bailian_asr',
  'open_ai_speech',
  'eleven_labs',
])

function isVoiceBargeInAck(v: unknown): v is VoiceBargeInInterruptAck {
  if (!isRecord(v)) return false
  return (
    typeof v.interrupted === 'boolean' &&
    typeof v.session_id === 'string' &&
    typeof v.utterance_seq === 'number' &&
    Number.isFinite(v.utterance_seq)
  )
}

function isVoiceTtsStateEvent(v: unknown): v is VoiceTtsStateEvent {
  if (!isRecord(v)) return false
  if (
    typeof v.session_id !== 'string' ||
    typeof v.utterance_seq !== 'number' ||
    !Number.isFinite(v.utterance_seq) ||
    typeof v.state !== 'string' ||
    !VALID_TTS_PLAYBACK_STATES.has(v.state as VoiceTtsPlaybackState) ||
    typeof v.speaking !== 'boolean' ||
    typeof v.buffered_ms !== 'number' ||
    !Number.isFinite(v.buffered_ms)
  ) {
    return false
  }
  // Enforce < 256 B metadata-only contract (zero PCM payloads in WebView JS).
  if ('pcm_base64' in v || 'audio' in v || 'bytes' in v) return false
  try {
    if (JSON.stringify(v).length >= MAX_VOICE_TTS_EVENT_BYTES) return false
  } catch {
    return false
  }
  return v.diagnostic_code === undefined || v.diagnostic_code === null || typeof v.diagnostic_code === 'string'
}

function isSpeechEnrollResult(v: unknown): v is SpeechEnrollResult {
  if (!isRecord(v)) return false
  return (
    typeof v.credential_receipt_id === 'string' &&
    v.credential_receipt_id.length > 0 &&
    typeof v.provider === 'string' &&
    VALID_SPEECH_PROVIDERS.has(v.provider as SpeechCredentialProvider) &&
    typeof v.fingerprint_redacted === 'string' &&
    v.fingerprint_redacted.length > 0
  )
}

function isVoiceCaptureStarted(v: unknown): v is VoiceCaptureStarted {
  if (!isRecord(v)) return false
  return (
    typeof v.started === 'boolean' &&
    typeof v.sample_rate_hz === 'number' &&
    typeof v.max_duration_ms === 'number'
  )
}

function isVoiceLevelEvent(v: unknown): v is VoiceLevelEvent {
  if (!isRecord(v)) return false
  return (
    typeof v.rms === 'number' &&
    Number.isFinite(v.rms) &&
    typeof v.elapsed_ms === 'number' &&
    Number.isFinite(v.elapsed_ms)
  )
}

function isVoiceTranscriptionResult(v: unknown): v is VoiceTranscriptionResult {
  if (!isRecord(v)) return false
  return (
    typeof v.raw_text === 'string' &&
    (v.polished_text === undefined || v.polished_text === null || typeof v.polished_text === 'string') &&
    (v.used_polish === undefined || typeof v.used_polish === 'boolean') &&
    (v.fallback_reason === undefined || v.fallback_reason === null || typeof v.fallback_reason === 'string') &&
    typeof v.engine_id === 'string' &&
    VALID_STT_ENGINES.has(v.engine_id as SttEngineId) &&
    typeof v.duration_ms === 'number' &&
    typeof v.latency_ms === 'number'
  )
}

function isExportArtifactResult(v: unknown): v is ExportArtifactResult {
  if (!isRecord(v)) return false
  return (
    typeof v.saved === 'boolean' &&
    typeof v.byte_len === 'number' &&
    (v.file_name === undefined || v.file_name === null || typeof v.file_name === 'string')
  )
}

const ARTIFACT_PREVIEW_URL_PREFIX = 'hex-artifact://localhost/'

function isStagedArtifactPreview(v: unknown): v is StagedArtifactPreview {
  if (!isRecord(v)) return false
  return (
    typeof v.token === 'string' &&
    v.token.length > 0 &&
    !/[\s/?#\\]/.test(v.token) &&
    typeof v.url === 'string' &&
    v.url === `${ARTIFACT_PREVIEW_URL_PREFIX}${v.token}`
  )
}

function isLocalPreviewFileResult(v: unknown): v is LocalPreviewFileResult {
  if (!isRecord(v)) return false
  return (
    typeof v.file_name === 'string' &&
    v.file_name.length > 0 &&
    typeof v.display_path === 'string' &&
    typeof v.content_utf8 === 'string' &&
    typeof v.byte_len === 'number' &&
    Number.isFinite(v.byte_len) &&
    v.byte_len >= 0
  )
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null
}

function isBackendLoginSession(v: unknown): v is BackendLoginSession {
  if (!isRecord(v)) return false
  return (
    typeof v.session_id === 'string' &&
    v.session_id.length > 0 &&
    typeof v.backend_id === 'string' &&
    v.backend_id.length > 0
  )
}

function isBackendLoginOutputEvent(v: unknown): v is BackendLoginOutputEvent {
  if (!isRecord(v)) return false
  return (
    typeof v.session_id === 'string' &&
    typeof v.backend_id === 'string' &&
    typeof v.chunk === 'string' &&
    Array.isArray(v.urls) &&
    v.urls.every((u) => typeof u === 'string')
  )
}

function isBackendLoginExitEvent(v: unknown): v is BackendLoginExitEvent {
  if (!isRecord(v)) return false
  return (
    typeof v.session_id === 'string' &&
    typeof v.backend_id === 'string' &&
    typeof v.reason === 'string' &&
    VALID_LOGIN_EXIT_REASONS.has(v.reason as BackendLoginExitReason)
  )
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
  private readonly activeLoginUnsubscribers = new Set<() => void>()
  private readonly activeVoiceUnsubscribers = new Set<() => void>()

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
      const res = await bridge.invoke<unknown>('hex_cli_status', {})
      return parseCliStatusResult(res)
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async installCli(): Promise<CliStatusResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_install_cli', {})
      return parseCliStatusResult(res)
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

  async openInEditor(args: DesktopFileActionArgs): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('open_in_editor', {
        sessionId: args.sessionId,
        scopeId: args.scopeId,
        relPath: args.relPath,
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async openInTerminal(args: DesktopFileActionArgs): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('open_in_terminal', {
        sessionId: args.sessionId,
        scopeId: args.scopeId,
        relPath: args.relPath,
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async restartDaemon(): Promise<RestartDaemonResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_restart_daemon', {})
      if (
        !isRecord(res) ||
        typeof res.restarted !== 'boolean' ||
        typeof res.daemon_pid !== 'number' ||
        typeof res.daemon_instance_epoch !== 'number'
      ) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_restart_daemon',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        restarted: res.restarted,
        daemon_pid: res.daemon_pid,
        daemon_instance_epoch: res.daemon_instance_epoch,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async applyAppUpdateRestart(args: ApplyAppUpdateRestartArgs): Promise<ApplyAppUpdateRestartOutcome> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_apply_app_update_restart', {
        targetVersion: args.targetVersion,
        binaryDigest: args.binaryDigest,
      })
      if (isRecord(res) && res.outcome === 'committed' && typeof res.active_version === 'string') {
        return { outcome: 'committed', active_version: res.active_version }
      }
      if (isRecord(res) && res.outcome === 'rolled_back' && typeof res.reason === 'string') {
        return { outcome: 'rolled_back', reason: res.reason }
      }
      throw new ProtocolErrorException({
        code: 'invalid_frame',
        message: 'Malformed outcome returned from hex_apply_app_update_restart',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async readThirdPartyNotices(): Promise<ThirdPartyNotices> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_read_third_party_notices', {})
      if (
        !isRecord(res) ||
        typeof res.schema_version !== 'number' ||
        !Array.isArray(res.rust_crates) ||
        !Array.isArray(res.npm_packages)
      ) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed notices returned from hex_read_third_party_notices',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        schema_version: res.schema_version,
        generated_from_lock_sha256:
          typeof res.generated_from_lock_sha256 === 'string' ? res.generated_from_lock_sha256 : '',
        source: typeof res.source === 'string' ? res.source : 'bundled',
        rust_crates: res.rust_crates as ThirdPartyNotices['rust_crates'],
        npm_packages: res.npm_packages as ThirdPartyNotices['npm_packages'],
      }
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

  async startBackendLogin(backendId: string): Promise<BackendLoginSession> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_backend_login_start', { backendId })
      if (!isBackendLoginSession(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed session returned from hex_backend_login_start',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return { session_id: res.session_id, backend_id: res.backend_id }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async writeBackendLogin(sessionId: string, input: string): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_backend_login_write', { sessionId, input })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async closeBackendLogin(sessionId: string): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_backend_login_close', { sessionId })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async subscribeBackendLoginEvents(handlers: BackendLoginEventHandlers): Promise<() => void> {
    const bridge = await this.getBridge()
    let active = true
    let unlistenOutput: TauriUnlistenFn | null = null
    let unlistenExit: TauriUnlistenFn | null = null

    const cleanup = () => {
      active = false
      if (unlistenOutput) {
        const fn = unlistenOutput
        unlistenOutput = null
        fn()
      }
      if (unlistenExit) {
        const fn = unlistenExit
        unlistenExit = null
        fn()
      }
    }

    const [outRes, exitRes] = await Promise.allSettled([
      bridge.listen<BackendLoginOutputEvent>('hex://backend-login-output', (ev) => {
        if (!active || this.disposed) return
        if (isBackendLoginOutputEvent(ev?.payload)) {
          handlers.onOutput({
            session_id: ev.payload.session_id,
            backend_id: ev.payload.backend_id,
            chunk: ev.payload.chunk,
            urls: ev.payload.urls,
          })
        }
      }),
      bridge.listen<BackendLoginExitEvent>('hex://backend-login-exit', (ev) => {
        if (!active || this.disposed) return
        if (isBackendLoginExitEvent(ev?.payload)) {
          handlers.onExit({
            session_id: ev.payload.session_id,
            backend_id: ev.payload.backend_id,
            reason: ev.payload.reason,
          })
        }
      }),
    ])

    if (outRes.status === 'fulfilled') unlistenOutput = outRes.value
    if (exitRes.status === 'fulfilled') unlistenExit = exitRes.value

    if (outRes.status === 'rejected' || exitRes.status === 'rejected') {
      cleanup()
      const firstErr = outRes.status === 'rejected' ? outRes.reason : exitRes.status === 'rejected' ? exitRes.reason : null
      throw new ProtocolErrorException(normalizeProtocolError(firstErr))
    }

    if (!active || this.disposed) {
      cleanup()
      return () => {}
    }

    this.activeLoginUnsubscribers.add(cleanup)
    return () => {
      this.activeLoginUnsubscribers.delete(cleanup)
      cleanup()
    }
  }

  async openExternalHttps(url: string): Promise<void> {
    const bridge = await this.getBridge()
    try {
      // Exact camelCase contract with crates/hex-desktop/src/invoke.rs::OpenExternalHttpsArgs ({ href }).
      await bridge.invoke<void>('hex_open_external_https', { href: url })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async readLocalPreviewFile(
    path: string,
    ctx?: LocalPreviewFileContext,
  ): Promise<LocalPreviewFileResult> {
    const bridge = await this.getBridge()
    const sessionId = ctx?.sessionId?.trim() || ''
    const scopeId = ctx?.scopeId?.trim() || ''
    // INV-V45-05 (msg_976e4c0b89af): Strict pair-only semantics — pass { path, sessionId, scopeId }
    // ONLY when BOTH are non-empty; when either is missing, omit BOTH so only { path } is sent.
    const payload: { path: string; sessionId?: string; scopeId?: string } =
      sessionId && scopeId ? { path, sessionId, scopeId } : { path }
    try {
      const res = await bridge.invoke<unknown>('hex_read_local_preview_file', payload)
      if (!isLocalPreviewFileResult(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_read_local_preview_file',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        file_name: res.file_name,
        display_path: res.display_path,
        content_utf8: res.content_utf8,
        byte_len: res.byte_len,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async startVoiceCapture(): Promise<VoiceCaptureStarted> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_voice_start_capture', {})
      if (!isVoiceCaptureStarted(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_voice_start_capture',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        started: res.started,
        sample_rate_hz: res.sample_rate_hz,
        max_duration_ms: res.max_duration_ms,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async stopAndTranscribeVoice(args: VoiceStopAndTranscribeArgs): Promise<VoiceTranscriptionResult> {
    const bridge = await this.getBridge()
    const payload: Record<string, unknown> = {
      engineId: args.engineId,
      aiPolish: args.aiPolish,
    }
    if (args.sessionId != null) payload.sessionId = args.sessionId
    if (args.workspaceScopeId != null) payload.workspaceScopeId = args.workspaceScopeId
    if (args.languageHint != null) payload.languageHint = args.languageHint
    try {
      const res = await bridge.invoke<unknown>('hex_voice_stop_and_transcribe', payload)
      if (!isVoiceTranscriptionResult(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_voice_stop_and_transcribe',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return res
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async cancelVoiceCapture(): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_voice_cancel_capture', {})
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async subscribeVoiceLevel(handler: VoiceLevelHandler): Promise<() => void> {
    const bridge = await this.getBridge()
    let active = true
    let unlisten: TauriUnlistenFn | null = null
    const cleanup = () => {
      active = false
      if (unlisten) {
        const fn = unlisten
        unlisten = null
        fn()
      }
    }
    const [res] = await Promise.allSettled([
      bridge.listen<VoiceLevelEvent>('hex://voice-level', (ev) => {
        if (!active || this.disposed) return
        if (isVoiceLevelEvent(ev?.payload)) {
          handler({ rms: ev.payload.rms, elapsed_ms: ev.payload.elapsed_ms })
        }
      }),
    ])
    if (res.status === 'fulfilled') {
      unlisten = res.value
    } else {
      cleanup()
      throw new ProtocolErrorException(normalizeProtocolError(res.reason))
    }
    if (!active || this.disposed) {
      cleanup()
      return () => {}
    }
    this.activeVoiceUnsubscribers.add(cleanup)
    return () => {
      this.activeVoiceUnsubscribers.delete(cleanup)
      cleanup()
    }
  }

  async startInterviewVoiceCapture(): Promise<VoiceCaptureStarted> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_voice_start_interview_capture', {})
      if (!isVoiceCaptureStarted(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_voice_start_interview_capture',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        started: res.started,
        sample_rate_hz: res.sample_rate_hz,
        max_duration_ms: res.max_duration_ms,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async bargeInInterruptVoice(args: VoiceBargeInInterruptArgs): Promise<VoiceBargeInInterruptAck> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_voice_barge_in_interrupt', {
        sessionId: args.sessionId,
        utteranceSeq: args.utteranceSeq,
      })
      if (!isVoiceBargeInAck(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_voice_barge_in_interrupt',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        interrupted: res.interrupted,
        session_id: res.session_id,
        utterance_seq: res.utterance_seq,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async subscribeVoiceTtsState(handler: VoiceTtsStateHandler): Promise<() => void> {
    const bridge = await this.getBridge()
    let active = true
    let unlisten: TauriUnlistenFn | null = null
    const cleanup = () => {
      active = false
      if (unlisten) {
        const fn = unlisten
        unlisten = null
        fn()
      }
    }
    const [res] = await Promise.allSettled([
      bridge.listen<VoiceTtsStateEvent>('hex://voice-tts-state', (ev) => {
        if (!active || this.disposed) return
        if (isVoiceTtsStateEvent(ev?.payload)) {
          handler({
            session_id: ev.payload.session_id,
            utterance_seq: ev.payload.utterance_seq,
            state: ev.payload.state,
            speaking: ev.payload.speaking,
            buffered_ms: ev.payload.buffered_ms,
            diagnostic_code: (ev.payload.diagnostic_code ?? null) as SpeechDiagnosticCode | null,
          })
        }
      }),
    ])
    if (res.status === 'fulfilled') {
      unlisten = res.value
    } else {
      cleanup()
      throw new ProtocolErrorException(normalizeProtocolError(res.reason))
    }
    if (!active || this.disposed) {
      cleanup()
      return () => {}
    }
    this.activeVoiceUnsubscribers.add(cleanup)
    return () => {
      this.activeVoiceUnsubscribers.delete(cleanup)
      cleanup()
    }
  }

  async enrollSpeechCredential(args: SpeechEnrollArgs): Promise<SpeechEnrollResult> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_speech_enroll_credential', {
        provider: args.provider,
        challengeId: args.challengeId,
      })
      if (!isSpeechEnrollResult(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed receipt returned from hex_speech_enroll_credential',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return {
        credential_receipt_id: res.credential_receipt_id,
        provider: res.provider,
        fingerprint_redacted: res.fingerprint_redacted,
      }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async exportArtifact(args: ExportArtifactArgs): Promise<ExportArtifactResult> {
    const bridge = await this.getBridge()
    const payload: Record<string, unknown> = {
      kind: args.kind,
      filenameSuggested: args.filenameSuggested,
      content: args.content,
    }
    if (args.encoding !== undefined) payload.encoding = args.encoding
    try {
      const res = await bridge.invoke<unknown>('hex_export_artifact', payload)
      if (!isExportArtifactResult(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_export_artifact',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      const rawFileName = typeof res.file_name === 'string' ? res.file_name.trim() : ''
      const fileName = rawFileName ? (rawFileName.split(/[\\/]/).pop()?.trim() ?? '') : ''
      return fileName
        ? { saved: res.saved, byte_len: res.byte_len, file_name: fileName }
        : { saved: res.saved, byte_len: res.byte_len }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async stageArtifactPreview(html: string): Promise<StagedArtifactPreview> {
    const bridge = await this.getBridge()
    try {
      const res = await bridge.invoke<unknown>('hex_stage_artifact_preview', { html })
      if (!isStagedArtifactPreview(res)) {
        throw new ProtocolErrorException({
          code: 'invalid_frame',
          message: 'Malformed result returned from hex_stage_artifact_preview',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return { url: res.url, token: res.token }
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  async revokeArtifactPreview(token: string): Promise<void> {
    const bridge = await this.getBridge()
    try {
      await bridge.invoke<void>('hex_revoke_artifact_preview', { token })
    } catch (err) {
      throw new ProtocolErrorException(normalizeProtocolError(err))
    }
  }

  dispose(): void {
    this.disposed = true
    this.eventsReadyInvoked = false
    for (const unsub of this.activeLoginUnsubscribers) {
      unsub()
    }
    this.activeLoginUnsubscribers.clear()
    for (const unsub of this.activeVoiceUnsubscribers) {
      unsub()
    }
    this.activeVoiceUnsubscribers.clear()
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
