// Transport-agnostic HexClient interface consuming @hexagon/protocol-ts zero-drift bindings
// and frozen Wave 3.2A desktop R5 IPC contracts.
import {
  MAX_CHUNKED_FILE_BYTES,
  MAX_FILE_CHUNK_BYTES,
  type AttachmentKind,
  type AttachmentToken,
  type BackendUpdatePlanId,
  type BotContextEpochSummary,
  type BotContextUsageEntry,
  type CommandId,
  type CommandRequest,
  type CommandResponse,
  type CommitDroppedImportRequest,
  type CommitDroppedImportResult,
  type EpochCapsuleDigest,
  type EpochCapsuleView,
  type EpochInheritMode,
  type EpochManageAction,
  type EpochRotationPolicy,
  type EpochRotationScope,
  type EpochTriggerSource,
  type McpServerId,
  type NeedsYouEntryId,
  type ProtocolError,
  type QueryRequest,
  type QueryResponse,
  type RequestId,
  type SafeU64,
  type SessionId,
  type Sha256Hex,
  type SpeechChallengeId,
  type SpeechCredentialProvider,
  type SpeechDiagnosticCode,
  type StageDroppedImportResult,
  type StreamPayload,
  type StreamTopic,
  type SttEngineId,
  type SubscriptionId,
  type UuidV7,
  type VoiceTranscriptionResult,
  type WorkspaceScope,
  type WorkspaceScopeId,
  type CredentialReceiptId,
} from '@hexagon/protocol-ts'
import { isMac } from '@/keymap'
import type {
  ConnectionRecoverySummary,
  ConnectionSupervisorState,
} from './connectionSupervisor'
import { decodeBase64ToBytes, sha256HexBytes } from './demoAdeP0Handlers'
import { demoBytesToBase64 } from './demoWorktreeBrowserHandlers'

export type {
  ConnectionRecoverySummary,
  ConnectionSupervisorState,
  SystemWakeEventPayload,
} from './connectionSupervisor'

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

const KNOWN_ERROR_CODES: ReadonlySet<string> = new Set([
  'protocol_version_mismatch',
  'unauthorized',
  'invalid_frame',
  'unsupported',
  'internal',
  'not_found',
  'conflict',
  'validation_failed',
  'safe_integer_overflow',
  'quota_exhausted',
  'rate_limited',
  'auth_expired',
  'backend_unavailable',
  'backend_blocked',
  'backend_ambiguous',
  'context_overflow',
  'unknown_side_effect_in_flight',
  'policy_hard_refusal',
  'permission_denied_by_user',
  'user_cancelled',
  'stale_attempt_epoch',
  'unbound_workspace_memory_denied',
  'secret_redaction_blocked',
  'max_bot_hops_reached',
  'cua_unsupported',
  'cua_permission_missing',
  'cua_focus_lost',
  'browser_unavailable',
])

function tryParseProtocolErrorJson(raw: string): ProtocolError | null {
  const trimmed = raw.trim()
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return null
  try {
    const parsed = JSON.parse(trimmed) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null
    const candidate = parsed as Partial<ProtocolError>
    if (
      typeof candidate.code === 'string' &&
      KNOWN_ERROR_CODES.has(candidate.code) &&
      typeof candidate.message === 'string'
    ) {
      return normalizeProtocolError(candidate)
    }
  } catch {
    return null
  }
  return null
}

export function normalizeProtocolError(err: unknown): ProtocolError {
  if (err instanceof ProtocolErrorException) {
    return err.protocolError
  }
  if (typeof err === 'string') {
    const parsed = tryParseProtocolErrorJson(err)
    if (parsed) return parsed
    return {
      code: 'internal',
      message: err,
      retryable: true,
      recovery_action: { kind: 'retry' },
    }
  }
  if (err && typeof err === 'object') {
    const e = err as Partial<ProtocolError>
    if (
      typeof e.code === 'string' &&
      KNOWN_ERROR_CODES.has(e.code) &&
      typeof e.message === 'string' &&
      typeof e.retryable === 'boolean' &&
      e.recovery_action &&
      typeof e.recovery_action === 'object'
    ) {
      return e as ProtocolError
    }
    if (typeof e.code === 'string' && KNOWN_ERROR_CODES.has(e.code) && typeof e.message === 'string') {
      return {
        code: e.code as ProtocolError['code'],
        message: e.message,
        details: typeof e.details === 'string' ? e.details : undefined,
        retryable: typeof e.retryable === 'boolean' ? e.retryable : false,
        recovery_action:
          e.recovery_action && typeof e.recovery_action === 'object'
            ? e.recovery_action
            : { kind: 'none' },
      }
    }
    if (typeof e.message === 'string') {
      const parsed = tryParseProtocolErrorJson(e.message)
      if (parsed) return parsed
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
    message: 'Unexpected transport error',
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
  trigger: 'resync_required' | 'daemon_instance_epoch_changed' | 'backend_unavailable' | 'system_wake'
  subscriptionId: SubscriptionId | null
  /** V418 (§3): Triggering stream topic for scoped `resync_required` notices. */
  topic?: StreamTopic | null
  /**
   * V418 (§3): Set by `resyncHandler` when an actively running `session_timeline` stream
   * must resubscribe with `sinceSeq: undefined` (`null` on wire) to replay `TurnStarted` + deltas.
   */
  forceReplayFromStart?: boolean
  reason: string
  /**
   * Authoritative stream head seq for same-instance `resync_required` ONLY.
   * Strictly `null` for `daemon_instance_epoch_changed` and `backend_unavailable`
   * (where resubscription MUST pass `sinceSeq: null`).
   */
  currentHeadSeq: SafeU64 | null
  previousEpoch: SafeU64 | null
  daemonInstanceEpoch: SafeU64 | null
  /** P1-6A: `true` when streams resumed incrementally by `lastSeq` on the same daemon epoch. */
  resumedFromLastSeq?: boolean
  /** P1-6A: Measured disconnect/sleep duration in milliseconds when known. */
  downtimeMs?: number
  /** P1-6A: Monotonic `hex://system-wake` epoch associated with this recovery, if any. */
  wakeEpoch?: number | null
  /** P1-6A (`INV-P1BC-12`): `true` when an unconfirmed non-idempotent write was in flight during disconnect (NEVER silently replayed). */
  hadUnconfirmedWriteInFlight?: boolean
  /** P1-6A (`INV-P1BC-12`): Number of unconfirmed write commands in flight when disconnect occurred. */
  unconfirmedWriteCount?: number
}

export type ResyncSnapshotHandler = (notice: ResyncNotice) => Promise<void> | void
export type ConnectionStateChangeHandler = (state: ConnectionSupervisorState) => void
export type RecoverySummaryHandler = (summary: ConnectionRecoverySummary) => void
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
export type CliDriftStatus = 'not_installed' | 'current' | 'stale_target' | 'missing_bundled_binary'

export interface CliStatusResult {
  status: CliInstallStatus
  drift_status?: CliDriftStatus
  bundled_path?: string | null
  installed_target?: string | null
  manual_command?: string | null
  ephemeral_bundle?: boolean | null
  on_path?: boolean | null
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

/** V38-PROTO-DESKTOP `hex://native-drag-hover` zero-path hover coordinates (`INV-V38-DROP-01`). */
export interface NativeDragHoverEvent {
  phase: 'enter' | 'over' | 'leave'
  x: number
  y: number
}

export type NativeDragHoverHandler = (event: NativeDragHoverEvent) => void
export type IdeDropStagedHandler = (result: StageDroppedImportResult) => void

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

/** Wave 3.5 `hex_voice_barge_in_interrupt` args matching `voice.rs::BargeInInterruptArgs`. */
export interface VoiceBargeInInterruptArgs {
  sessionId: string
  utteranceSeq: SafeU64
}

/** Wave 3.5 `hex_voice_barge_in_interrupt` result matching `voice.rs::BargeInInterruptAck`. */
export interface VoiceBargeInInterruptAck {
  interrupted: boolean
  session_id: string
  utterance_seq: SafeU64
}

/** Wave 3.5 playback phase matching `voice.rs::VoiceTtsPlaybackState`. */
export type VoiceTtsPlaybackState =
  | 'idle'
  | 'playing'
  | 'interrupted'
  | 'completed'
  | 'fallback_local'
  | 'error'

/** Wave 3.5 `hex://voice-tts-state` `< 256 B` metadata payload matching `voice.rs::VoiceTtsStateEvent` (0 B PCM). */
export interface VoiceTtsStateEvent {
  session_id: string
  utterance_seq: SafeU64
  state: VoiceTtsPlaybackState
  speaking: boolean
  buffered_ms: number
  diagnostic_code?: SpeechDiagnosticCode | null
}

export type VoiceTtsStateHandler = (event: VoiceTtsStateEvent) => void

/** Wave 3.5 `hex_speech_enroll_credential` args matching `invoke.rs::SpeechEnrollArgs`. */
export interface SpeechEnrollArgs {
  provider: SpeechCredentialProvider
  challengeId: SpeechChallengeId
}

/** Wave 3.5 `hex_speech_enroll_credential` non-secret receipt matching `enrollment.rs::SpeechEnrollResult`. */
export interface SpeechEnrollResult {
  credential_receipt_id: CredentialReceiptId
  provider: SpeechCredentialProvider
  fingerprint_redacted: string
}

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
  file_name?: string
}

/** Optional session/workspace scope context forwarded to `hex_read_local_preview_file` (INV-V45-05). */
export interface LocalPreviewFileContext {
  sessionId?: SessionId
  scopeId?: WorkspaceScopeId
}

/** D68-UI / INV-D68-03 bounded read-only local preview result (`hex_read_local_preview_file`). */
export interface LocalPreviewFileResult {
  file_name: string
  display_path: string
  content_utf8: string
  byte_len: SafeU64
}

/** D70 / INV-D70-08 isolated `hex-artifact://localhost/<token>` sandbox preview handle. */
export interface StagedArtifactPreview {
  url: string
  token: string
}

/** P1-3 `hex_mcp_oauth_start` args matching `crates/hex-desktop/src/oauth_callback.rs::OAuthStartArgs`. */
export interface McpOAuthStartArgs {
  serverId: McpServerId
  extraScopes?: string[]
}

/** P1-3 `hex_mcp_oauth_start` non-secret outcome matching `oauth_callback.rs::OAuthStartOutcome`. */
export interface McpOAuthStartOutcome {
  server_id: McpServerId
  authorize_url: string
  redirect_uri: string
  expires_at_ms: SafeU64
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
  /** V38-PROTO-DESKTOP native two-step system trash (`trash_workspace_entry`, `INV-V38-TREE-01`). */
  trashWorkspaceEntry?(args: DesktopFileActionArgs): Promise<void>
  /** V38-PROTO-DESKTOP Stage 2 Finder drop commit (`commit_dropped_import`, `INV-V38-DROP-02`). */
  commitDroppedImport?(req: CommitDroppedImportRequest): Promise<CommitDroppedImportResult>
  /** V38-PROTO-DESKTOP zero-path native drag hover stream (`hex://native-drag-hover`). */
  subscribeNativeDragHover?(handler: NativeDragHoverHandler): Promise<() => void>
  /** V38-PROTO-DESKTOP Stage 1 Finder drop staged stream (`hex://ide-drop-staged`). */
  subscribeIdeDropStaged?(handler: IdeDropStagedHandler): Promise<() => void>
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
  /** P1-3 desktop loopback OAuth 2.1 launcher (`hex_mcp_oauth_start({ serverId, extraScopes })`). */
  startMcpOAuth?(args: McpOAuthStartArgs): Promise<McpOAuthStartOutcome>
  /** D68-UI + INV-V45-05 bounded read-only local preview file read (`hex_read_local_preview_file`). */
  readLocalPreviewFile?(path: string, ctx?: LocalPreviewFileContext): Promise<LocalPreviewFileResult>
  /** Wave 3.4B native zero-JS-audio voice capture & transcription invokes (`hex_voice_*` + `hex://voice-level`). */
  startVoiceCapture?(): Promise<VoiceCaptureStarted>
  stopAndTranscribeVoice?(args: VoiceStopAndTranscribeArgs): Promise<VoiceTranscriptionResult>
  cancelVoiceCapture?(): Promise<void>
  subscribeVoiceLevel?(handler: VoiceLevelHandler): Promise<() => void>
  /** Wave 3.5 native full-duplex interview capture, `<20ms` barge-in, `<256 B` TTS state & Keychain enrollment. */
  startInterviewVoiceCapture?(): Promise<VoiceCaptureStarted>
  bargeInInterruptVoice?(args: VoiceBargeInInterruptArgs): Promise<VoiceBargeInInterruptAck>
  subscribeVoiceTtsState?(handler: VoiceTtsStateHandler): Promise<() => void>
  enrollSpeechCredential?(args: SpeechEnrollArgs): Promise<SpeechEnrollResult>
  /** Wave 3.4B native 0600 atomic artifact export (`hex_export_artifact`). */
  exportArtifact?(args: ExportArtifactArgs): Promise<ExportArtifactResult>
  /** D70 / INV-D70-08 memory-staged `hex-artifact://localhost/<token>` HTML sandbox preview. */
  stageArtifactPreview?(html: string): Promise<StagedArtifactPreview>
  revokeArtifactPreview?(token: string): Promise<void>
  pickAndBindWorkspace(): Promise<PickWorkspaceResult>
  subscribe(
    topic: StreamTopic,
    handlers: StreamHandlers,
    options?: SubscribeOptions,
  ): Promise<StreamSubscriptionHandle>
  unsubscribe(subscriptionId: SubscriptionId): Promise<void>
  ensureListenerReady?(): Promise<void>
  setResyncHandler(handler: ResyncSnapshotHandler | null): void
  setConnectionStateHandler?(handler: ConnectionStateChangeHandler | null): void
  setRecoverySummaryHandler?(handler: RecoverySummaryHandler | null): void
  getConnectionSupervisorState?(): ConnectionSupervisorState
  setHostErrorHandler(handler: HostErrorHandler | null): void
  setHostCommandAckHandler(handler: HostCommandAckHandler | null): void
  setWorkspaceBoundHandler(handler: WorkspaceBoundHandler | null): void
  setNavigateHandler?(handler: DesktopNavigateHandler | null): void
  setAttachmentsHandler?(handler: DesktopAttachmentsHandler | null): void
  setMediaBatchStartedHandler?(handler: DesktopMediaBatchStartedHandler | null): void
  getDaemonInstanceEpoch(): SafeU64 | null
  dispose(): Promise<void>
}

export {
  MAX_CHUNKED_FILE_BYTES,
  MAX_FILE_CHUNK_BYTES,
  MAX_GITHUB_AUTO_FIX_ATTEMPTS,
  MAX_GITHUB_CHECK_LOG_BYTES,
  MAX_MANAGED_PROCESSES_PER_SESSION,
  MAX_MANAGED_PROCESS_LOG_READ_BYTES,
  MAX_PTY_INPUT_BYTES,
  MAX_UDS_FRAME_BYTES,
} from '@hexagon/protocol-ts'

const clientUtf8Decoder = new TextDecoder('utf-8', { fatal: false })

/** P0-10 / INV-ADE-26: reads up to 2 MiB via <= 32 KiB chunks with cross-chunk UTF-8 reassembly. */
export async function readWorkspaceFileChunked(
  client: HexClient,
  sessionId: SessionId,
  scopeId: WorkspaceScopeId,
  relPath: string,
  isStillValid: () => boolean,
  messages?: { fileTooLarge?: string; conflict?: string },
): Promise<{ contentUtf8: string; sha256: Sha256Hex; byteLength: number } | null> {
  const parts: Uint8Array[] = []
  let offset = 0
  let totalBytes: number | null = null
  let sha256: Sha256Hex = ''
  const maxChunks = Math.ceil(MAX_CHUNKED_FILE_BYTES / MAX_FILE_CHUNK_BYTES) + 2
  const tooLargeMsg = messages?.fileTooLarge ?? 'File exceeds 2 MiB limit'
  const conflictMsg = messages?.conflict ?? 'File changed on disk while reading'

  for (let i = 0; i < maxChunks; i += 1) {
    if (!isStillValid()) return null
    const res = await client.query({
      op: 'read_workspace_file_chunk',
      session_id: sessionId,
      workspace_scope_id: scopeId,
      rel_path: relPath,
      offset_bytes: offset,
      max_bytes: MAX_FILE_CHUNK_BYTES,
    })
    if (!isStillValid()) return null
    if (res.op !== 'workspace_file_chunk' || res.rel_path !== relPath || res.session_id !== sessionId) {
      throw new ProtocolErrorException({ code: 'invalid_frame', message: 'Unexpected chunked file response', retryable: false, recovery_action: { kind: 'none' } })
    }
    if (res.total_bytes > MAX_CHUNKED_FILE_BYTES) {
      throw new ProtocolErrorException({ code: 'validation_failed', message: tooLargeMsg, retryable: false, recovery_action: { kind: 'none' } })
    }
    if (totalBytes === null) {
      totalBytes = res.total_bytes
      sha256 = res.sha256
    } else if (res.total_bytes !== totalBytes || res.sha256 !== sha256) {
      throw new ProtocolErrorException({ code: 'conflict', message: conflictMsg, retryable: true, recovery_action: { kind: 'retry' } })
    }
    const decoded = decodeBase64ToBytes(res.chunk_base64)
    if (!decoded || decoded.byteLength !== res.chunk_bytes || res.offset_bytes !== offset) {
      throw new ProtocolErrorException({ code: 'invalid_frame', message: 'Corrupt file chunk payload', retryable: false, recovery_action: { kind: 'none' } })
    }
    parts.push(decoded)
    offset += decoded.byteLength
    if (offset > totalBytes) {
      throw new ProtocolErrorException({ code: 'validation_failed', message: tooLargeMsg, retryable: false, recovery_action: { kind: 'none' } })
    }
    if (res.eof) {
      if (offset !== totalBytes) {
        throw new ProtocolErrorException({ code: 'invalid_frame', message: 'Truncated chunked file stream', retryable: true, recovery_action: { kind: 'retry' } })
      }
      const combined = new Uint8Array(totalBytes)
      let cursor = 0
      for (const p of parts) { combined.set(p, cursor); cursor += p.byteLength }
      return { contentUtf8: clientUtf8Decoder.decode(combined), sha256, byteLength: totalBytes }
    }
  }
  throw new ProtocolErrorException({ code: 'validation_failed', message: tooLargeMsg, retryable: false, recovery_action: { kind: 'none' } })
}

/** P0-10 / INV-ADE-26 / INV-ADE-27: 3-phase <= 2 MiB chunked write with <= 32 KiB chunks and CAS SHA-256. */
export async function writeWorkspaceFileChunked(
  client: HexClient,
  sessionId: SessionId,
  scopeId: WorkspaceScopeId,
  relPath: string,
  rawBytes: Uint8Array,
  expectedSha256: Sha256Hex,
  isStillValid: () => boolean,
  fileTooLargeMsg = 'File exceeds 2 MiB limit',
): Promise<{ sha256: Sha256Hex; bytesWritten: number } | null> {
  if (rawBytes.byteLength > MAX_CHUNKED_FILE_BYTES) {
    throw new ProtocolErrorException({ code: 'validation_failed', message: fileTooLargeMsg, retryable: false, recovery_action: { kind: 'none' } })
  }
  const contentSha = sha256HexBytes(rawBytes)
  const beginRes = await client.command({
    op: 'begin_workspace_file_write',
    session_id: sessionId,
    workspace_scope_id: scopeId,
    rel_path: relPath,
    total_bytes: rawBytes.byteLength,
    expected_sha256: expectedSha256,
  })
  if (!isStillValid() || beginRes.op !== 'workspace_file_write_begun') return null

  const chunkLimit = Math.max(1, Math.min(MAX_FILE_CHUNK_BYTES, beginRes.max_chunk_bytes))
  for (let offset = 0; offset < rawBytes.byteLength; offset += chunkLimit) {
    if (!isStillValid()) return null
    const slice = rawBytes.subarray(offset, Math.min(rawBytes.byteLength, offset + chunkLimit))
    const appendRes = await client.command({
      op: 'append_workspace_file_chunk',
      session_id: sessionId,
      upload_id: beginRes.upload_id,
      offset_bytes: offset,
      chunk_base64: demoBytesToBase64(slice),
    })
    if (!isStillValid() || appendRes.op !== 'workspace_file_chunk_appended') return null
  }

  const commitRes = await client.command({
    op: 'commit_workspace_file_write',
    session_id: sessionId,
    upload_id: beginRes.upload_id,
    expected_sha256: expectedSha256,
    content_sha256: contentSha,
  })
  if (!isStillValid() || commitRes.op !== 'workspace_file_write_committed') return null
  return { sha256: commitRes.sha256, bytesWritten: commitRes.bytes_written }
}

export const IDE_HIGHLIGHT_THRESHOLD_BYTES = 256 * 1024 // 256 KiB

type PtySanitizerState = 'normal' | 'esc' | 'csi' | 'osc' | 'osc_esc' | 'dcs' | 'dcs_esc'

const MAX_OSC_BUFFER_LEN = 4096
const MAX_CSI_BUFFER_LEN = 128
const MAX_OSC7501_HINT_LEN = 256
const SAFE_CSI_FINALS = new Set([
  'm', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'L', 'M', 'P', 'S', 'T', 'X', '@', 'd', 'f', 'h', 'l', 'r', 's', 'u',
])

export interface SanitizedOsc7501Hint {
  raw: string
}

/** INV-ADE-13 stateful streaming ANSI/OSC sanitizer (chunk-boundary safe, hard-blocks OSC 52 & OSC 1337). */
export class StreamingPtySanitizer {
  private state: PtySanitizerState = 'normal'
  private csiBuf = ''
  private oscBuf = ''
  public readonly osc7501Hints: SanitizedOsc7501Hint[] = []
  public blockedOscCount = 0

  reset(): void {
    this.state = 'normal'
    this.csiBuf = ''
    this.oscBuf = ''
    this.osc7501Hints.length = 0
    this.blockedOscCount = 0
  }

  private finalizeOsc(): void {
    const payload = this.oscBuf
    this.oscBuf = ''
    const semiIdx = payload.indexOf(';')
    const codeStr = semiIdx === -1 ? payload : payload.slice(0, semiIdx)
    if (codeStr === '7501') {
      const body = (semiIdx === -1 ? '' : payload.slice(semiIdx + 1)).slice(0, MAX_OSC7501_HINT_LEN)
      this.osc7501Hints.push({ raw: body })
      if (this.osc7501Hints.length > 32) this.osc7501Hints.shift()
      return
    }
    this.blockedOscCount += 1
  }

  feed(chunk: string): string {
    let out = ''
    for (let i = 0; i < chunk.length; i += 1) {
      const ch = chunk[i]
      const code = chunk.charCodeAt(i)
      if (this.state === 'normal') {
        if (code === 0x1b) this.state = 'esc'
        else if (code === 0x9d) { this.oscBuf = ''; this.state = 'osc' }
        else if (code === 0x9b) { this.csiBuf = ''; this.state = 'csi' }
        else if (code === 0x90 || code === 0x9e || code === 0x9f) this.state = 'dcs'
        else out += ch
        continue
      }
      if (this.state === 'esc') {
        if (ch === '[') { this.csiBuf = ''; this.state = 'csi' }
        else if (ch === ']') { this.oscBuf = ''; this.state = 'osc' }
        else if (ch === 'P' || ch === '^' || ch === '_' || ch === 'X') this.state = 'dcs'
        else if (ch === '7' || ch === '8' || ch === 'M' || ch === 'D' || ch === 'E') { out += `\x1b${ch}`; this.state = 'normal' }
        else this.state = 'normal'
        continue
      }
      if (this.state === 'csi') {
        if (code >= 0x40 && code <= 0x7e) {
          if (SAFE_CSI_FINALS.has(ch) && !this.csiBuf.includes('t')) out += `\x1b[${this.csiBuf}${ch}`
          this.csiBuf = ''; this.state = 'normal'
        } else if (this.csiBuf.length < MAX_CSI_BUFFER_LEN && code >= 0x20 && code <= 0x3f) {
          this.csiBuf += ch
        } else {
          this.csiBuf = ''; this.state = 'normal'
        }
        continue
      }
      if (this.state === 'osc') {
        if (code === 0x07 || code === 0x9c) { this.finalizeOsc(); this.state = 'normal' }
        else if (code === 0x1b) this.state = 'osc_esc'
        else if (this.oscBuf.length < MAX_OSC_BUFFER_LEN) this.oscBuf += ch
        continue
      }
      if (this.state === 'osc_esc') {
        this.finalizeOsc()
        this.state = 'normal'
        if (ch !== '\\') i -= 1
        continue
      }
      if (this.state === 'dcs') {
        if (code === 0x07 || code === 0x9c) { this.blockedOscCount += 1; this.state = 'normal' }
        else if (code === 0x1b) this.state = 'dcs_esc'
        continue
      }
      if (this.state === 'dcs_esc') {
        if (code === 0x1b) continue
        if (code === 0x07 || code === 0x9c || ch === '\\') { this.blockedOscCount += 1; this.state = 'normal' }
        else this.state = 'dcs'
      }
    }
    return out
  }
}

export function sanitizePtyChunks(chunks: readonly string[]): { text: string; blockedOscCount: number; osc7501Hints: SanitizedOsc7501Hint[] } {
  const sanitizer = new StreamingPtySanitizer()
  let text = ''
  for (const c of chunks) text += sanitizer.feed(c)
  return { text, blockedOscCount: sanitizer.blockedOscCount, osc7501Hints: sanitizer.osc7501Hints }
}

/** Strips safe SGR/CSI ANSI sequences without using control-character regexes. */
export function stripAnsiSequences(text: string): string {
  let out = ''
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 0x1b) {
      const next = text[i + 1]
      if (next === '[') {
        i += 2
        while (i < text.length) {
          const c = text.charCodeAt(i)
          if (c >= 0x40 && c <= 0x7e) break
          i += 1
        }
        continue
      }
      if (next === '7' || next === '8' || next === 'M' || next === 'D' || next === 'E') {
        i += 1
        continue
      }
      continue
    }
    out += text[i]
  }
  return out
}

export interface PtyWorkspaceLink {
  path: string
  line: number
  raw: string
  startIndex: number
  endIndex: number
}

export interface PtyLocalhostLink {
  url: string
  startIndex: number
  endIndex: number
}

export function parseWorkspacePathLink(candidate: string): { path: string; line: number } | null {
  const trimmed = candidate.replace(/^['"`([]+|['"`)\],.;]+$/g, '')
  if (!trimmed || trimmed.includes('://') || trimmed.startsWith('/') || trimmed.includes('\\')) return null
  const match = trimmed.match(/^([A-Za-z0-9._@/-]+):(\d{1,7})(?::\d{1,6})?$/)
  if (!match) return null
  const relPath = match[1]
  const line = Number(match[2])
  if (!Number.isInteger(line) || line < 1 || !relPath.includes('.')) return null
  if (/^[A-Za-z]:/.test(relPath)) return null
  const segments = relPath.split('/')
  if (segments.some((seg) => seg.length === 0 || seg === '.' || seg === '..')) return null
  return { path: relPath, line }
}

export function parseLocalhostUrlLink(candidate: string): string | null {
  const trimmed = candidate.replace(/^['"`([]+|['"`)\],.;]+$/g, '')
  if (!/^http:\/\/(?:localhost|127\.0\.0\.1):\d{1,5}(?:\/[^\s"'<>]*)?$/i.test(trimmed)) return null
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' || parsed.username || parsed.password) return null
    if (parsed.hostname !== 'localhost' && parsed.hostname !== '127.0.0.1') return null
    const port = Number(parsed.port)
    if (!Number.isInteger(port) || port < 1 || port > 65_535) return null
    return parsed.href
  } catch {
    return null
  }
}

export function findPtyLinksInLine(lineText: string): { paths: PtyWorkspaceLink[]; urls: PtyLocalhostLink[] } {
  const paths: PtyWorkspaceLink[] = []
  const urls: PtyLocalhostLink[] = []
  const tokenRe = /\S+/g
  let m: RegExpExecArray | null
  while ((m = tokenRe.exec(lineText)) !== null) {
    const raw = m[0]
    const url = parseLocalhostUrlLink(raw)
    if (url) { urls.push({ url, startIndex: m.index, endIndex: m.index + raw.length }); continue }
    const wsLink = parseWorkspacePathLink(raw)
    if (wsLink) paths.push({ ...wsLink, raw, startIndex: m.index, endIndex: m.index + raw.length })
  }
  return { paths, urls }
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

export interface ContextEpochListResult {
  session_id: SessionId
  room_boundary_seq: SafeU64
  epochs: BotContextEpochSummary[]
  member_usage: BotContextUsageEntry[]
}

export interface ContextEpochPolicyResult {
  effective: EpochRotationPolicy
  room_override: EpochRotationPolicy | null
  global_default: EpochRotationPolicy
}

export interface RotateContextEpochArgs {
  command_id: CommandId
  session_id: SessionId
  scope: EpochRotationScope
  inherit_mode?: EpochInheritMode
  focus_hint?: string | null
  trigger_source?: EpochTriggerSource
  carry_over_prompt?: string | null
}

function invalidContextEpochFrame(expected: string, got: string): ProtocolErrorException {
  return new ProtocolErrorException({
    code: 'invalid_frame',
    message: `Expected ${expected}, received ${got}`,
    retryable: false,
    recovery_action: { kind: 'none' },
  })
}

export async function listContextEpochs(
  client: HexClient,
  sessionId: SessionId,
  includeArchived = true,
): Promise<ContextEpochListResult> {
  const res = await client.query({ op: 'list_context_epochs', session_id: sessionId, include_archived: includeArchived })
  if (res.op !== 'context_epoch_list') throw invalidContextEpochFrame('context_epoch_list', res.op)
  return {
    session_id: res.session_id,
    room_boundary_seq: res.room_boundary_seq ?? 0,
    epochs: res.epochs ?? [],
    member_usage: res.member_usage ?? [],
  }
}

export async function getEpochCapsule(
  client: HexClient,
  sessionId: SessionId,
  capsuleId: UuidV7,
): Promise<EpochCapsuleView> {
  const res = await client.query({ op: 'get_epoch_capsule', session_id: sessionId, capsule_id: capsuleId })
  if (res.op !== 'epoch_capsule_detail') throw invalidContextEpochFrame('epoch_capsule_detail', res.op)
  return res.capsule
}

export async function getEpochPolicy(
  client: HexClient,
  sessionId?: SessionId | null,
): Promise<ContextEpochPolicyResult> {
  const res = await client.query({ op: 'get_epoch_policy', session_id: sessionId ?? null })
  if (res.op !== 'epoch_policy_detail') throw invalidContextEpochFrame('epoch_policy_detail', res.op)
  return {
    effective: res.effective,
    room_override: res.room_override ?? null,
    global_default: res.global_default,
  }
}

export async function rotateContextEpoch(
  client: HexClient,
  args: RotateContextEpochArgs,
): Promise<Extract<CommandResponse, { op: 'context_epoch_rotated' }>> {
  const res = await client.command({ op: 'rotate_context_epoch', ...args })
  if (res.op !== 'context_epoch_rotated') throw invalidContextEpochFrame('context_epoch_rotated', res.op)
  return res
}

export async function undoEpochRotation(
  client: HexClient,
  args: { command_id: CommandId; session_id: SessionId; rotation_id: UuidV7 },
): Promise<Extract<CommandResponse, { op: 'context_epoch_reverted' }>> {
  const res = await client.command({ op: 'undo_epoch_rotation', ...args })
  if (res.op !== 'context_epoch_reverted') throw invalidContextEpochFrame('context_epoch_reverted', res.op)
  return res
}

export async function updateEpochCapsule(
  client: HexClient,
  args: { session_id: SessionId; capsule_id: UuidV7; expected_revision: SafeU64; digest: EpochCapsuleDigest },
): Promise<EpochCapsuleView> {
  const res = await client.command({ op: 'update_epoch_capsule', ...args })
  if (res.op !== 'epoch_capsule_updated') throw invalidContextEpochFrame('epoch_capsule_updated', res.op)
  return res.capsule
}

export async function setEpochPolicy(
  client: HexClient,
  args: { session_id?: SessionId | null; policy: EpochRotationPolicy },
): Promise<Extract<CommandResponse, { op: 'epoch_policy_updated' }>> {
  const res = await client.command({ op: 'set_epoch_policy', session_id: args.session_id ?? null, policy: args.policy })
  if (res.op !== 'epoch_policy_updated') throw invalidContextEpochFrame('epoch_policy_updated', res.op)
  return res
}

export async function manageContextEpoch(
  client: HexClient,
  args: { session_id: SessionId; context_epoch_id: UuidV7; action: EpochManageAction },
): Promise<Extract<CommandResponse, { op: 'context_epoch_managed' }>> {
  const res = await client.command({ op: 'manage_context_epoch', ...args })
  if (res.op !== 'context_epoch_managed') throw invalidContextEpochFrame('context_epoch_managed', res.op)
  return res
}
