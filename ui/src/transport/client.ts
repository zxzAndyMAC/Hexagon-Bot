// Transport-agnostic HexClient interface consuming @hexagon/protocol-ts zero-drift bindings
// and frozen Wave 3.2A desktop R5 IPC contracts.
import type {
  AttachmentKind,
  AttachmentToken,
  BackendUpdatePlanId,
  CommandRequest,
  CommandResponse,
  NeedsYouEntryId,
  ProtocolError,
  QueryRequest,
  QueryResponse,
  RequestId,
  SafeU64,
  SessionId,
  Sha256Hex,
  StreamPayload,
  StreamTopic,
  SttEngineId,
  SubscriptionId,
  VoiceTranscriptionResult,
  WorkspaceScope,
  WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { isMac } from '@/keymap'

export class ProtocolErrorException extends Error {
  readonly protocolError: ProtocolError
  readonly code: ProtocolError['code']
  readonly retryable: boolean
  readonly recovery_action: ProtocolError['recovery_action']

  constructor(error: ProtocolError) {
    super(error.message)
    this.name = 'ProtocolErrorException'
    this.protocolError = error
    this.code = error.code
    this.retryable = error.retryable
    this.recovery_action = error.recovery_action
  }
}

export function normalizeProtocolError(err: unknown): ProtocolError {
  if (err instanceof ProtocolErrorException) {
    return err.protocolError
  }
  if (err && typeof err === 'object') {
    const e = err as Partial<ProtocolError>
    if (
      typeof e.code === 'string' &&
      typeof e.message === 'string' &&
      typeof e.retryable === 'boolean' &&
      e.recovery_action &&
      typeof e.recovery_action === 'object'
    ) {
      return e as ProtocolError
    }
    if (typeof e.message === 'string') {
      return {
        code: 'internal',
        message: e.message,
        retryable: true,
        recovery_action: { kind: 'retry' },
      }
    }
  }
  return {
    code: 'internal',
    message: typeof err === 'string' ? err : 'Unexpected transport error',
    retryable: true,
    recovery_action: { kind: 'retry' },
  }
}

export interface StreamHandlers {
  onEvent: (payload: StreamPayload, seq: SafeU64) => void
  onError?: (error: ProtocolError) => void
}

export interface SubscribeOptions {
  subscriptionId?: SubscriptionId
  sinceSeq?: SafeU64 | null
}

export interface StreamSubscriptionHandle {
  readonly subscriptionId: SubscriptionId
  readonly topic: StreamTopic
  /** Returns the current active subscription_id (rotates to a brand-new unique ID after resync/recovery). */
  getCurrentSubscriptionId: () => SubscriptionId
  getLastSeq: () => SafeU64 | null
  unsubscribe: () => Promise<void>
}

export interface ResyncNotice {
  trigger: 'resync_required' | 'daemon_instance_epoch_changed' | 'backend_unavailable'
  subscriptionId: SubscriptionId | null
  reason: string
  /**
   * Authoritative stream head seq for same-instance `resync_required` ONLY.
   * Strictly `null` for `daemon_instance_epoch_changed` and `backend_unavailable`
   * (where resubscription MUST pass `sinceSeq: null`).
   */
  currentHeadSeq: SafeU64 | null
  previousEpoch: SafeU64 | null
  daemonInstanceEpoch: SafeU64 | null
}

export type ResyncSnapshotHandler = (notice: ResyncNotice) => Promise<void> | void
export type HostErrorHandler = (error: ProtocolError, requestId: RequestId | null) => void
export type HostCommandAckHandler = (result: CommandResponse, requestId: RequestId) => void
export type WorkspaceBoundHandler = (scope: WorkspaceScope) => Promise<void> | void
export type CuaStopTriggerSource = 'ui_button' | 'host_hotkey'

export type PickWorkspaceResult =
  | { status: 'bound'; scope: WorkspaceScope }
  | { status: 'cancelled' }

export interface WorkspaceBoundEventPayload {
  scope: WorkspaceScope
}

export type CliInstallStatus = 'installed' | 'available' | 'blocked' | 'unavailable'

export interface CliStatusResult {
  status: CliInstallStatus
}

export interface ConfirmBackendUpdateArgs {
  planId: BackendUpdatePlanId
  expectedPin: Sha256Hex
}

/** Frozen R5 Desktop media staging item (snake_case DTO). */
export interface DesktopPickedAttachment {
  attachment_token: AttachmentToken
  asset_kind: AttachmentKind
  display_name: string
  mime_type: string
  byte_len: SafeU64
}

export type DesktopAttachmentRejectionCode =
  | 'unsupported'
  | 'too_large'
  | 'too_many'
  | 'duplicate'
  | 'session_required'
  | 'stage_failed'

export interface DesktopAttachmentRejection {
  index: number
  code: DesktopAttachmentRejectionCode
  message: string
}

export interface DesktopAttachmentBatch {
  session_id: SessionId | null
  items: DesktopPickedAttachment[]
  rejected: DesktopAttachmentRejection[]
}

export interface DesktopMediaBatchStartedEvent {
  batch_id: string
}

export type DesktopNavigateEvent =
  | { target_kind: 'session'; target_id: SessionId }
  | { target_kind: 'needs_you'; target_id: NeedsYouEntryId }

export interface DesktopNotificationContext {
  sessionId: SessionId | null
  muteTurn?: boolean
  muteNeedsYou?: boolean
}

export interface DesktopFileActionArgs {
  sessionId: SessionId
  scopeId: WorkspaceScopeId
  relPath: string
}

/** Wave 3.4A `hex_restart_daemon({})` result matching `crates/hex-desktop/src/invoke.rs::RestartDaemonResult`. */
export interface RestartDaemonResult {
  restarted: boolean
  daemon_pid: number
  daemon_instance_epoch: SafeU64
}

/** Wave 3.4A `hex_apply_app_update_restart` camelCase request matching `upgrade_launcher.rs::ApplyUpgradeRequest`. */
export interface ApplyAppUpdateRestartArgs {
  targetVersion: string
  binaryDigest: Sha256Hex
}

/** Wave 3.4A `hex_apply_app_update_restart` tagged union matching `upgrade_launcher.rs::ApplyUpgradeOutcome`. */
export type ApplyAppUpdateRestartOutcome =
  | { outcome: 'committed'; active_version: string }
  | { outcome: 'rolled_back'; reason: string }

/** Wave 3.4A third-party notice package entry matching `notices.rs::NoticePackage`. */
export interface NoticePackage {
  name: string
  version: string
  license: string
  repository?: string | null
}

/** Wave 3.4A lazy-loaded notices payload matching `notices.rs::ThirdPartyNotices`. */
export interface ThirdPartyNotices {
  schema_version: number
  generated_from_lock_sha256: string
  source: string
  rust_crates: NoticePackage[]
  npm_packages: NoticePackage[]
}

export type SystemPermissionKind =
  | 'accessibility'
  | 'screen_recording'
  | 'microphone'
  | 'notifications'
  | 'automation'
  | 'camera'

export type SystemPermissionStatus =
  | 'granted'
  | 'denied'
  | 'not_determined'
  | 'needs_restart'
  | 'unavailable'

export interface SystemPermissionRow {
  kind: SystemPermissionKind
  purpose: string
  status: SystemPermissionStatus
}

export type ShellPathProbeStatus =
  | 'pending'
  | 'loaded'
  | 'timeout'
  | 'busy'
  | 'unsupported_shell'
  | 'invalid_output'
  | 'probe_failed'

export interface ShellPathStatus {
  status: ShellPathProbeStatus
  directory_count: number
}

export interface BackendLoginSession {
  session_id: string
  backend_id: string
}

export interface BackendLoginOutputEvent {
  session_id: string
  backend_id: string
  chunk: string
  urls: string[]
}

export type BackendLoginExitReason = 'eof' | 'closed' | 'timeout' | 'error'

export interface BackendLoginExitEvent {
  session_id: string
  backend_id: string
  reason: BackendLoginExitReason
}

export interface BackendLoginEventHandlers {
  onOutput: (ev: BackendLoginOutputEvent) => void
  onExit: (ev: BackendLoginExitEvent) => void
}

/** Wave 3.4B `hex_voice_start_capture({})` acknowledgement matching `voice.rs::VoiceCaptureStarted`. */
export interface VoiceCaptureStarted {
  started: boolean
  sample_rate_hz: number
  max_duration_ms: SafeU64
}

/** Wave 3.4B `hex://voice-level` event payload matching `voice.rs::VoiceLevelEvent`. */
export interface VoiceLevelEvent {
  rms: number
  elapsed_ms: SafeU64
}

/** Wave 3.4B `hex_voice_stop_and_transcribe` args matching `voice.rs::StopAndTranscribeArgs`. */
export interface VoiceStopAndTranscribeArgs {
  sessionId?: SessionId | null
  workspaceScopeId?: WorkspaceScopeId | null
  engineId: SttEngineId
  languageHint?: string | null
  aiPolish: boolean
}

export type VoiceLevelHandler = (event: VoiceLevelEvent) => void

export type ArtifactExportKind = 'html' | 'svg' | 'png' | 'md' | 'csv' | 'json'
export type ArtifactExportEncoding = 'utf8' | 'base64'

/** Wave 3.4B `hex_export_artifact` args matching `invoke.rs::ExportArtifactArgs`. */
export interface ExportArtifactArgs {
  kind: ArtifactExportKind
  filenameSuggested: string
  content: string
  encoding?: ArtifactExportEncoding
}

/** Wave 3.4B `hex_export_artifact` result matching `invoke.rs::ExportArtifactResult`. */
export interface ExportArtifactResult {
  saved: boolean
  byte_len: SafeU64
}

export type DesktopNavigateHandler = (event: DesktopNavigateEvent) => Promise<void> | void
export type DesktopAttachmentsHandler = (batch: DesktopAttachmentBatch) => Promise<void> | void
export type DesktopMediaBatchStartedHandler = (event: DesktopMediaBatchStartedEvent) => void

export interface HexClient {
  readonly mode: 'tauri' | 'demo'
  query(req: QueryRequest): Promise<QueryResponse>
  command(req: CommandRequest): Promise<CommandResponse>
  /** Wave 3 privileged native-attested command channel (`hex_native_command({ frame })`). */
  nativeCommand?(req: CommandRequest): Promise<CommandResponse>
  /** Wave 3 dedicated backend update confirmation invoke (`hex_confirm_backend_update({ requestId, planId, expectedPin })`). */
  confirmBackendUpdate?(args: ConfirmBackendUpdateArgs): Promise<CommandResponse>
  /** Zero-arg CLI status probe (`hex_cli_status({})`). */
  cliStatus?(): Promise<CliStatusResult>
  /** Zero-arg CLI installer (`hex_install_cli({})`). */
  installCli?(): Promise<CliStatusResult>
  /** Zero-arg native notification opt-in (`hex_enable_notifications({})`). */
  enableNotifications?(): Promise<boolean>
  /** Wave 3.2A desktop shell media staging & native file/permission invokes. */
  pickComposerAttachments?(sessionId: SessionId): Promise<DesktopAttachmentBatch>
  pasteComposerImage?(sessionId: SessionId): Promise<DesktopAttachmentBatch>
  pickAvatarImage?(): Promise<DesktopPickedAttachment>
  cancelMediaBatch?(batchId: string): Promise<void>
  revealInFinder?(args: DesktopFileActionArgs): Promise<void>
  openWith?(args: DesktopFileActionArgs): Promise<void>
  openInEditor?(args: DesktopFileActionArgs): Promise<void>
  openInTerminal?(args: DesktopFileActionArgs): Promise<void>
  restartDaemon?(): Promise<RestartDaemonResult>
  applyAppUpdateRestart?(args: ApplyAppUpdateRestartArgs): Promise<ApplyAppUpdateRestartOutcome>
  readThirdPartyNotices?(): Promise<ThirdPartyNotices>
  setNotificationContext?(ctx: DesktopNotificationContext): Promise<void>
  getSystemPermissionsStatus?(): Promise<SystemPermissionRow[]>
  requestSystemPermission?(kind: SystemPermissionKind): Promise<SystemPermissionRow>
  openSystemPermissionSettings?(kind: SystemPermissionKind): Promise<void>
  getShellPathStatus?(): Promise<ShellPathStatus>
  /** W351 interactive CLI/ACP native login PTY bridge (`hex_backend_login_*` + `hex://backend-login-*`). */
  startBackendLogin?(backendId: string): Promise<BackendLoginSession>
  writeBackendLogin?(sessionId: string, input: string): Promise<void>
  closeBackendLogin?(sessionId: string): Promise<void>
  subscribeBackendLoginEvents?(handlers: BackendLoginEventHandlers): Promise<() => void>
  /** Stage 1 validated HTTPS external browser open (`hex_open_external_https({ href })`). */
  openExternalHttps?(url: string): Promise<void>
  /** Wave 3.4B native zero-JS-audio voice capture & transcription invokes (`hex_voice_*` + `hex://voice-level`). */
  startVoiceCapture?(): Promise<VoiceCaptureStarted>
  stopAndTranscribeVoice?(args: VoiceStopAndTranscribeArgs): Promise<VoiceTranscriptionResult>
  cancelVoiceCapture?(): Promise<void>
  subscribeVoiceLevel?(handler: VoiceLevelHandler): Promise<() => void>
  /** Wave 3.4B native 0600 atomic artifact export (`hex_export_artifact`). */
  exportArtifact?(args: ExportArtifactArgs): Promise<ExportArtifactResult>
  pickAndBindWorkspace(): Promise<PickWorkspaceResult>
  subscribe(
    topic: StreamTopic,
    handlers: StreamHandlers,
    options?: SubscribeOptions,
  ): Promise<StreamSubscriptionHandle>
  unsubscribe(subscriptionId: SubscriptionId): Promise<void>
  ensureListenerReady?(): Promise<void>
  setResyncHandler(handler: ResyncSnapshotHandler | null): void
  setHostErrorHandler(handler: HostErrorHandler | null): void
  setHostCommandAckHandler(handler: HostCommandAckHandler | null): void
  setWorkspaceBoundHandler(handler: WorkspaceBoundHandler | null): void
  setNavigateHandler?(handler: DesktopNavigateHandler | null): void
  setAttachmentsHandler?(handler: DesktopAttachmentsHandler | null): void
  setMediaBatchStartedHandler?(handler: DesktopMediaBatchStartedHandler | null): void
  getDaemonInstanceEpoch(): SafeU64 | null
  dispose(): Promise<void>
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

/**
 * macOS Tauri desktop runtime detection.
 * Locked with W1B-DESKTOP (msg_0ddba6755512): on macOS desktop shell, Shift+Cmd+.
 * is captured globally by the Tauri host; the UI keydown listener skips duplicate dispatch.
 */
export function isMacDesktopTauri(macOverride = isMac): boolean {
  return isTauriRuntime() && macOverride
}
