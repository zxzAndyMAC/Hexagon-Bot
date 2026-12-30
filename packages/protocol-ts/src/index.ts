export type * from "./bindings";

import type {
  AccountProfileInput,
  AllowlistedFixId,
  ApprovalReceiptId,
  AskWizardDraftAnswer,
  AttachmentToken,
  PersistedQueuedMessage,
  AuditLogFilter,
  BackendDispatchReadiness,
  BackendId,
  BotId,
  BotVoiceProfile,
  CandidateRejectTag,
  CapabilityOverride,
  CliAdapterManifest,
  ClientFrame,
  CommandId,
  CommandRequest,
  ConfigImportMode,
  ContextUsage,
  CredentialReceiptId,
  CssRevertTarget,
  CssStyleMutation,
  DiffAnnotationRef,
  DoubaoTtsResourceId,
  EpochCapsuleDigest,
  EpochInheritMode,
  EpochManageAction,
  EpochRotationPolicy,
  EpochRotationScope,
  EpochTriggerSource,
  FallbackChainId,
  FrameId,
  GitStashOp,
  GitSyncOp,
  GroupId,
  GroupTaskId,
  HiringCancelReason,
  HiringId,
  ImagePoint,
  LinkedWorkspaceRoot,
  LspPosition,
  ManagedProcessId,
  McpServerDraftInput,
  McpServerId,
  MultiElementAnnotationBundle,
  NativeExecutionMode,
  PersonaOverlay,
  QueryRequest,
  ReplyTarget,
  RequestId,
  SafeU64,
  ScmAccountScope,
  ServerFrame,
  SessionId,
  Sha256Hex,
  SpeechConfigPatch,
  SpeechCredentialProvider,
  SpeechRouteTestKind,
  StorageCleanupTarget,
  StreamDeliveryMode,
  StreamTopic,
  SttEngineId,
  SubscriptionId,
  TextHighlightRange,
  ThreadStatusFacet,
  TurnId,
  UiResumeState,
  UserToolHookSpec,
  UuidV7,
  VoiceSettings,
  VoiceSynthChunk,
  WizardContextRef,
  WorkspaceEntryKind,
  WorkspaceScopeId,
  WorkspaceUploadId,
  WorktreeId,
} from "./bindings";

/** Current wire protocol version (must match `hex_protocol::PROTOCOL_VERSION`). */
export const PROTOCOL_VERSION = 1 as const;

/** Minimum wire protocol version accepted by the daemon. */
export const MIN_SUPPORTED_PROTOCOL_VERSION = 1 as const;

/** D15 upper bound for all `SafeU64` wire fields (`2^53 - 1`). */
export const MAX_SAFE_JS_INTEGER = 9_007_199_254_740_991 as const;

/** Default memory tombstone undo window in milliseconds (`5s`). */
export const MEMORY_UNDO_WINDOW_MS = 5_000 as const;

/** Maximum raw media payload bytes transferred per chunked media query response (`32 KiB`). */
export const MAX_MEDIA_CHUNK_BYTES = 32_768 as const;

/** Maximum UTF-8 byte length of a single persisted assistant message full text (`256 KiB`). */
export const MAX_ASSISTANT_FULL_TEXT_BYTES = 262_144 as const;

/** Minimum UTF-8 byte budget accepted by `read_timeline_entry_text_chunk` (`4 B`, 1 UTF-8 scalar). */
export const MIN_TIMELINE_TEXT_CHUNK_BYTES = 4 as const;

/** Maximum UTF-8 byte budget transferred per `timeline_entry_text_chunk` response (`24 KiB`). */
export const MAX_TIMELINE_TEXT_CHUNK_BYTES = 24_576 as const;

/** Maximum raw pixel payload bytes transferred per `BrowserFrameChunk` response (`32 KiB`). */
export const MAX_BROWSER_FRAME_CHUNK_BYTES = MAX_MEDIA_CHUNK_BYTES;

/** Maximum raw avatar image payload size accepted by host staging and `UploadAvatar` (`2 MiB`). */
export const MAX_AVATAR_TOTAL_BYTES = 2_097_152 as const;

/** Maximum UTF-8 character count permitted in `ReplyReference.excerpt` (`240` chars, D29-6). */
export const MAX_REPLY_EXCERPT_CHARS = 240 as const;

/** Minimum permitted `SpendGuardrails.max_tool_steps_per_turn` bound (`1`). */
export const MIN_TOOL_STEPS_PER_TURN = 1 as const;

/** Default `SpendGuardrails.max_tool_steps_per_turn` limit (`32`, contract `1..=200`). */
export const DEFAULT_MAX_TOOL_STEPS_PER_TURN = 32 as const;

/** Maximum permitted `SpendGuardrails.max_tool_steps_per_turn` bound (`200`). */
export const MAX_TOOL_STEPS_PER_TURN = 200 as const;

/** Maximum page size (`limit` / `comment_limit`) for group task queries (`50`). */
export const MAX_GROUP_TASK_PAGE_LIMIT = 50 as const;

/** Maximum UTF-8 character length accepted for `SearchHistory.query` (`256`). */
export const MAX_HISTORY_SEARCH_QUERY_CHARS = 256 as const;

/** Maximum UTF-8 character length emitted for `HistorySearchHit.snippet` (`240`). */
export const MAX_HISTORY_SEARCH_SNIPPET_CHARS = 240 as const;

/** Default page limit for `SearchHistory` (`20`). */
export const DEFAULT_HISTORY_SEARCH_LIMIT = 20 as const;

/** Maximum page limit for `SearchHistory` (`50`). */
export const MAX_HISTORY_SEARCH_LIMIT = 50 as const;

/** Maximum pagination offset for `SearchHistory` (`500`). */
export const MAX_HISTORY_SEARCH_OFFSET = 500 as const;

/** Maximum byte size permitted for a workspace `.hexignore` file (`32 KiB`). */
export const MAX_HEXIGNORE_BYTES = 32_768 as const;

/** Maximum effective rule count permitted in a workspace `.hexignore` file (`256`). */
export const MAX_HEXIGNORE_RULES = 256 as const;

/** Maximum basis points permitted for `ContextUsage.cache_hit_rate_bps` (`10_000` = `100.00%`). */
export const MAX_CACHE_HIT_RATE_BPS = 10_000 as const;

/** Maximum UTF-8 byte length permitted for `CommandRequest::SteerTurn.text` (`32 KiB`). */
export const MAX_STEER_TEXT_BYTES = 32_768 as const;

/** Maximum staged attachment tokens permitted per `CommandRequest::SteerTurn` (`8`). */
export const MAX_STEER_ATTACHMENT_TOKENS = 8 as const;

/** Maximum inline diff review annotations attached to a single `SendMessage` (`16`). */
export const MAX_DIFF_ANNOTATIONS_PER_MESSAGE = 16 as const;

/** Maximum UTF-8 byte length permitted for `DiffAnnotationRef.comment` (`1_024` B). */
export const MAX_DIFF_ANNOTATION_COMMENT_BYTES = 1_024 as const;

/** Maximum UTF-8 byte length permitted for `DiffAnnotationRef.rel_path` (`512` B). */
export const MAX_DIFF_ANNOTATION_PATH_BYTES = 512 as const;

export const MAX_GUARDIAN_RISK_NOTE_BYTES = 512 as const;
export const MAX_SESSION_DRAFT_QUEUED_MESSAGES = 16 as const;
export const MAX_QUEUED_MESSAGE_TEXT_BYTES = 16_384 as const;
export const MAX_QUEUED_MESSAGE_MENTIONS = 16 as const;
export const MAX_SESSION_DRAFT_TEXT_BYTES = 32_768 as const;
export const MAX_SESSION_DRAFT_STASHED_BYTES = 32_768 as const;
/** Combined `text + stashed_text + queued messages` budget (`48 KiB`), keeping full draft frames `< 64 KiB`. */
export const MAX_SESSION_DRAFT_COMBINED_BYTES = 49_152 as const;
export const MAX_SESSION_DRAFT_ATTACHMENTS = 8 as const;
export const MAX_SESSION_DRAFT_TOKEN_BYTES = 128 as const;

// Wave 3.4A operational bounds
export const MAX_UI_RESUME_OPEN_SESSIONS = 32 as const;
export const MAX_UI_RESUME_STATE_BYTES = 8_192 as const;
export const MAX_AUDIT_LOG_TITLE_BYTES = 128 as const;
export const MAX_AUDIT_LOG_DETAIL_BYTES = 384 as const;
export const MAX_AUDIT_LOG_PAGE_LIMIT = 100 as const;
export const MAX_AUDIT_LOG_PAGE_BYTES = 49_152 as const;
export const MAX_CONFIG_BACKUP_PAYLOAD_BYTES = 45_056 as const;
export const MAX_SLASH_COMMAND_EXPANDED_BYTES = 24_576 as const;
export const MAX_ECOSYSTEM_SELECTED_ITEMS = 128 as const;
export const MAX_STORAGE_CLEANUP_TARGETS = 16 as const;

// Wave 3.4B voice STT & Active Runs bounds
export const MAX_VOICE_AUDIO_BYTES = 10_485_760 as const;
export const MAX_VOICE_DURATION_MS = 300_000 as const;
export const MAX_VOICE_CUSTOM_HOTWORDS = 50 as const;
export const MAX_VOICE_HOTWORD_BYTES = 64 as const;
export const MAX_VOICE_TRANSCRIPT_BYTES = 16_384 as const;
export const MAX_VOICE_LANGUAGE_HINT_BYTES = 16 as const;
export const MAX_ACTIVE_RUNS = 64 as const;
export const MAX_ACTIVE_RUNS_FRAME_BYTES = 16_384 as const;

// ADE-CORE-P0 operational bounds (P0-3 / P0-4 / P0-8 / P0-10)
export const MAX_CHUNKED_FILE_BYTES = 2_097_152 as const;
export const MAX_FILE_CHUNK_BYTES = 32_768 as const;
export const MAX_FILE_CHUNK_BASE64_BYTES = 43_692 as const;
export const MAX_UDS_FRAME_BYTES = 65_536 as const;
export const MAX_PTY_INPUT_BYTES = 16_384 as const;
export const MAX_GITHUB_CHECK_LOG_BYTES = 16_384 as const;
export const MAX_GITHUB_AUTO_FIX_ATTEMPTS = 2 as const;
export const MAX_GITHUB_PR_TITLE_BYTES = 256 as const;
export const MAX_GITHUB_PR_BODY_BYTES = 32_768 as const;
export const MAX_MANAGED_PROCESSES_PER_SESSION = 4 as const;
export const MAX_MANAGED_PROCESS_LOG_RING_BYTES = 262_144 as const;
export const MAX_MANAGED_PROCESS_LOG_READ_BYTES = 16_384 as const;
export const MAX_MANAGED_PROCESS_COMMAND_BYTES = 4_096 as const;
export const MAX_MANAGED_PROCESS_READY_PATTERN_BYTES = 256 as const;

// Wave 3.5 AI virtual employee hiring & speech synthesis bounds
export const MAX_VOICE_SYNTH_PCM_BYTES = 24_576 as const;
export const MAX_VOICE_SYNTH_BASE64_BYTES = 32_768 as const;
export const VOICE_SYNTH_SAMPLE_RATE_HZ = 24_000 as const;
export const VOICE_SYNTH_CHANNELS = 1 as const;
export const VOICE_SYNTH_BITS_PER_SAMPLE = 16 as const;
export const MAX_VOICE_TTS_EVENT_BYTES = 256 as const;
export const BARGE_IN_SHIELD_MS = 120 as const;
export const SPEECH_OUT_IDLE_STOP_SECS = 30 as const;
export const MAX_PERSONA_STYLE_BYTES = 1_024 as const;
export const MIN_BOT_SPEECH_RATE = -50 as const;
export const MAX_BOT_SPEECH_RATE = 100 as const;
export const MIN_BOT_LOUDNESS_RATE = -50 as const;
export const MAX_BOT_LOUDNESS_RATE = 100 as const;
export const MIN_BOT_EMOTION_SCALE_TENTHS = 10 as const;
export const MAX_BOT_EMOTION_SCALE_TENTHS = 15 as const;
export const MAX_BOT_TONE_HINT_BYTES = 160 as const;
export const MAX_SPEAKER_ID_BYTES = 128 as const;
export const MAX_HIRING_ROLE_INTENT_BYTES = 2_048 as const;
export const MAX_HIRING_INTERVIEW_TURN_BYTES = 16_384 as const;
export const MAX_HIRING_SWAP_NOTE_BYTES = 512 as const;
export const MAX_HIRING_SWAPS = 8 as const;
export const MAX_HIRING_INTERVIEW_TURNS = 24 as const;
export const MAX_HIRING_PEER_REVIEWERS = 3 as const;
export const MAX_HIRING_FOCUS_QUESTION_BYTES = 512 as const;
export const HIRING_PRESTUDY_TIMEOUT_SECS = 15 as const;
export const HIRING_PEER_REVIEW_TIMEOUT_SECS = 20 as const;

// Demo v3.8 / ADE-CORE-P1A operational bounds
export const MAX_V38_RESPONSE_PAYLOAD_BYTES = 49_152 as const;
export const MAX_GIT_STATUS_ENTRIES = 2_000 as const;
export const MAX_GIT_COMMIT_LOG_LIMIT = 50 as const;
export const MAX_GIT_BRANCH_LIST_LIMIT = 200 as const;
export const MAX_GIT_BATCH_PATHS = 256 as const;
export const MAX_QUICK_OPEN_QUERY_CHARS = 128 as const;
export const MAX_QUICK_OPEN_LIMIT = 100 as const;
export const MAX_CODE_SEARCH_MATCHES = 500 as const;
export const MAX_CODE_SEARCH_LINE_CHARS = 240 as const;
export const MAX_TRASH_DESCENDANT_SCAN = 1_000 as const;
export const MAX_DROP_IMPORT_TOP_LEVEL = 128 as const;
export const MAX_DROP_IMPORT_DEPTH = 16 as const;
export const MAX_DROP_IMPORT_FILES = 500 as const;
export const MAX_DROP_IMPORT_SINGLE_FILE_BYTES = 52_428_800 as const;
export const MAX_DROP_IMPORT_TOTAL_BYTES = 268_435_456 as const;

/** Valid wire values for `NativeExecutionMode` (D58). */
export const NATIVE_EXECUTION_MODES = [
  "tier1_zero_net_relay",
  "tier2_local_login_direct",
] as const satisfies readonly NativeExecutionMode[];

const NATIVE_EXECUTION_MODE_SET: ReadonlySet<string> = new Set(NATIVE_EXECUTION_MODES);

/** Runtime type guard for `NativeExecutionMode` wire values. */
export function isNativeExecutionMode(value: unknown): value is NativeExecutionMode {
  return typeof value === "string" && NATIVE_EXECUTION_MODE_SET.has(value);
}

/** Valid wire values for `BackendDispatchReadiness` (D58). */
export const BACKEND_DISPATCH_READINESS_VALUES = [
  "ready_direct",
  "ready_relay",
  "ready_demo",
  "needs_direct_or_relay",
  "needs_login",
  "not_installed",
  "quota_exhausted",
] as const satisfies readonly BackendDispatchReadiness[];

const BACKEND_DISPATCH_READINESS_SET: ReadonlySet<string> = new Set(
  BACKEND_DISPATCH_READINESS_VALUES,
);

/** Runtime type guard for `BackendDispatchReadiness` wire values. */
export function isBackendDispatchReadiness(value: unknown): value is BackendDispatchReadiness {
  return typeof value === "string" && BACKEND_DISPATCH_READINESS_SET.has(value);
}

/** Valid wire values for `SpeechCredentialProvider`. */
export const SPEECH_CREDENTIAL_PROVIDERS = [
  "doubao_speech",
  "groq_stt",
  "bailian_asr",
  "open_ai_speech",
  "eleven_labs",
] as const satisfies readonly SpeechCredentialProvider[];

const SPEECH_CREDENTIAL_PROVIDER_SET: ReadonlySet<string> = new Set(SPEECH_CREDENTIAL_PROVIDERS);

/** Runtime type guard for `SpeechCredentialProvider` wire values. */
export function isSpeechCredentialProvider(value: unknown): value is SpeechCredentialProvider {
  return typeof value === "string" && SPEECH_CREDENTIAL_PROVIDER_SET.has(value);
}

export const VOICE_LANGUAGE_HINTS = [
  "auto",
  "zh",
  "zh-CN",
  "zh-TW",
  "en",
  "ja",
  "es",
  "pt",
  "fr",
  "ko",
  "de",
] as const;

const VOICE_LANGUAGE_HINT_SET: ReadonlySet<string> = new Set(VOICE_LANGUAGE_HINTS);
const VOICE_AUDIO_TOKEN_RE = /^[A-Za-z0-9_-]{1,256}$/;
const GITHUB_REPO_SLUG_RE = /^[A-Za-z0-9._-]{1,100}\/[A-Za-z0-9._-]{1,100}$/;
const CREDENTIAL_PREFIX_RE = /(?:^|[^a-z0-9_-])(?:sk-|ghp_|github_pat_|xoxb-|xoxp-)/i;
const CREDENTIAL_MARKER_RE =
  /(?:api[_ -]?key|authorization:|bearer |token=|password=|secret=|-----begin )/i;

/** Validates padded standard Base64 without allocating a decoded buffer; returns raw byte count or `null`. */
export function decodedBase64ByteLength(input: string): number | null {
  if (input.length === 0 || input.length % 4 !== 0 || input.length > MAX_FILE_CHUNK_BASE64_BYTES) {
    return null;
  }
  let padding = 0;
  if (input.endsWith("==")) {
    const prev = input[input.length - 3];
    if (prev !== "A" && prev !== "Q" && prev !== "g" && prev !== "w") {
      return null;
    }
    padding = 2;
  } else if (input.endsWith("=")) {
    const prev = input[input.length - 2];
    if (prev === undefined || !"AEIMQUYcgkosw048".includes(prev)) {
      return null;
    }
    padding = 1;
  }
  const body = input.slice(0, input.length - padding);
  if (!/^[A-Za-z0-9+/]+$/.test(body)) {
    return null;
  }
  return (input.length / 4) * 3 - padding;
}

/** Returns true iff `slug` is a valid `owner/repo` GitHub slug without traversal segments. */
export function isValidGitHubRepoSlug(slug: string): boolean {
  if (!GITHUB_REPO_SLUG_RE.test(slug)) {
    return false;
  }
  const [owner, repo] = slug.split("/");
  return (
    owner !== undefined &&
    repo !== undefined &&
    owner !== "." &&
    owner !== ".." &&
    repo !== "." &&
    repo !== ".."
  );
}

/** Fail-closed check rejecting obvious plaintext credential markers in wire DTO strings. */
export function containsPlaintextCredential(text: string): boolean {
  return CREDENTIAL_PREFIX_RE.test(text) || CREDENTIAL_MARKER_RE.test(text);
}

function assertValidScmAccountScope(scope: ScmAccountScope, fieldPrefix: string): void {
  if (
    scope.host.trim().length === 0 ||
    utf8ByteLength(scope.host) > 253 ||
    hasAnyControlChar(scope.host) ||
    scope.host.includes("/") ||
    scope.host.includes("\\") ||
    containsPlaintextCredential(scope.host)
  ) {
    throw new RangeError(`Invalid ${fieldPrefix}.host`);
  }
  if (
    scope.account_id.trim().length === 0 ||
    scope.account_id !== scope.account_id.trim() ||
    scope.account_id === "." ||
    scope.account_id === ".." ||
    scope.account_id.includes("=") ||
    scope.account_id.includes("/") ||
    scope.account_id.includes("\\") ||
    hasAnyControlChar(scope.account_id) ||
    containsPlaintextCredential(scope.account_id)
  ) {
    throw new RangeError(`Invalid ${fieldPrefix}.account_id`);
  }
}

export function isValidVoiceLanguageHint(hint: string): boolean {
  return (
    utf8ByteLength(hint) <= MAX_VOICE_LANGUAGE_HINT_BYTES &&
    VOICE_LANGUAGE_HINT_SET.has(hint)
  );
}

function assertValidVoiceSettings(voice: VoiceSettings, fieldPrefix: string): void {
  if (voice.language_hint !== undefined && !isValidVoiceLanguageHint(voice.language_hint)) {
    throw new RangeError(`Invalid ${fieldPrefix}.language_hint: ${voice.language_hint}`);
  }
  const hotwords = voice.custom_hotwords ?? [];
  if (hotwords.length > MAX_VOICE_CUSTOM_HOTWORDS) {
    throw new RangeError(
      `${fieldPrefix}.custom_hotwords exceeds max count ${MAX_VOICE_CUSTOM_HOTWORDS}`,
    );
  }
  for (const word of hotwords) {
    if (
      word.trim().length === 0 ||
      utf8ByteLength(word) > MAX_VOICE_HOTWORD_BYTES ||
      hasAnyControlChar(word)
    ) {
      throw new RangeError(`Invalid ${fieldPrefix}.custom_hotwords entry`);
    }
  }
}

function assertValidAudioToken(token: string, fieldName: string): void {
  if (!VOICE_AUDIO_TOKEN_RE.test(token)) {
    throw new RangeError(`Invalid ${fieldName}: expected 1..=256 ASCII token characters`);
  }
}

const CLIENT_FRAME_TYPES = new Set<ClientFrame["type"]>([
  "ping",
  "query",
  "command",
  "subscribe",
  "unsubscribe",
]);

const SERVER_FRAME_TYPES = new Set<ServerFrame["type"]>([
  "pong",
  "query_result",
  "command_ack",
  "stream_event",
  "resync_required",
  "error",
]);

/** Returns whether a stream topic delivers coalesced snapshots or strict append-only deltas. */
export function getStreamDeliveryMode(topic: StreamTopic): StreamDeliveryMode {
  switch (topic.kind) {
    case "session_timeline":
    case "compose_draft":
    case "pty_output":
    case "backend_update":
    case "group_tasks":
    case "hiring":
      return "append_only_log";
    case "backend_status":
    case "usage_micro_card":
    case "cua_status":
    case "cua_global_status":
    case "browser_status":
    case "service_events":
    case "model_selection":
    case "quota_windows":
    case "keep_awake":
    case "app_update":
    case "stt_model_download":
    case "active_runs":
    case "workspace_diagnostics":
      return "snapshot";
  }
}

/** Returns true iff `value` is a non-negative safe integer (`0 <= value <= 2^53 - 1`). */
export function isSafeU64(value: number): value is SafeU64 {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 0 &&
    value <= MAX_SAFE_JS_INTEGER
  );
}

/** Fail-closed runtime assertion for D15 `SafeU64` wire values. */
export function assertSafeU64(value: number, fieldName = "value"): SafeU64 {
  if (!isSafeU64(value)) {
    throw new RangeError(
      `Invalid SafeU64 for ${fieldName}: expected integer in [0, ${MAX_SAFE_JS_INTEGER}], got ${String(value)}`,
    );
  }
  return value;
}

/** Builds a `ping` frame. */
export function createPingFrame(seq: number): Extract<ClientFrame, { type: "ping" }> {
  if (!Number.isInteger(seq) || seq < 0 || seq > 0xffff_ffff) {
    throw new RangeError(`Invalid ping seq: expected u32, got ${String(seq)}`);
  }
  return { type: "ping", seq };
}

/** Builds a read-only `query` channel frame. */
export function createQueryFrame(
  requestId: RequestId,
  query: QueryRequest,
): Extract<ClientFrame, { type: "query" }> {
  return {
    type: "query",
    request_id: requestId,
    query,
  };
}

/** Builds a state-mutating `command` channel frame. */
export function createCommandFrame(
  requestId: RequestId,
  command: CommandRequest,
): Extract<ClientFrame, { type: "command" }> {
  return {
    type: "command",
    request_id: requestId,
    command,
  };
}

/** Builds a `stream` subscription frame with optional `since_seq` incremental resume cursor. */
export function createSubscribeFrame(
  subscriptionId: SubscriptionId,
  topic: StreamTopic,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  const validatedSinceSeq =
    sinceSeq === undefined || sinceSeq === null
      ? null
      : assertSafeU64(sinceSeq, "since_seq");
  return {
    type: "subscribe",
    subscription_id: subscriptionId,
    topic,
    since_seq: validatedSinceSeq,
  };
}

/** Builds a `stream` unsubscribe frame. */
export function createUnsubscribeFrame(
  subscriptionId: SubscriptionId,
): Extract<ClientFrame, { type: "unsubscribe" }> {
  return {
    type: "unsubscribe",
    subscription_id: subscriptionId,
  };
}

function isUtf16CharBoundary(text: string, index: number): boolean {
  if (index <= 0 || index >= text.length) {
    return index === 0 || index === text.length;
  }
  const prev = text.charCodeAt(index - 1);
  const curr = text.charCodeAt(index);
  const splitsSurrogate =
    prev >= 0xd800 && prev <= 0xdbff && curr >= 0xdc00 && curr <= 0xdfff;
  return !splitsSurrogate;
}

/** Validates a half-open UTF-16 highlight range `[start_utf16, end_utf16)` against `text`. */
export function isValidTextHighlightRange(
  text: string,
  range: TextHighlightRange,
): boolean {
  const { start_utf16: start, end_utf16: end } = range;
  return (
    Number.isInteger(start) &&
    Number.isInteger(end) &&
    start >= 0 &&
    start < end &&
    end <= text.length &&
    isUtf16CharBoundary(text, start) &&
    isUtf16CharBoundary(text, end)
  );
}

/** Builds an append-only `group_tasks` stream subscription frame. */
export function createGroupTasksSubscribeFrame(
  subscriptionId: SubscriptionId,
  groupId?: GroupId | null,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(
    subscriptionId,
    { kind: "group_tasks", group_id: groupId ?? null },
    sinceSeq,
  );
}

/** Builds a bounded `search_history` query frame. */
export function createSearchHistoryFrame(
  requestId: RequestId,
  query: string,
  options?: {
    sessionId?: SessionId | null;
    workspaceScopeId?: WorkspaceScopeId | null;
    includeArchived?: boolean;
    limit?: number | null;
    offset?: number | null;
  },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "search_history",
    query,
    session_id: options?.sessionId ?? null,
    workspace_scope_id: options?.workspaceScopeId ?? null,
    include_archived: options?.includeArchived ?? false,
    limit: options?.limit ?? null,
    offset: options?.offset ?? null,
  });
}

/** Builds a chunked `export_session_markdown` query frame with `SafeU64` guards. */
export function createExportSessionMarkdownFrame(
  requestId: RequestId,
  sessionId: SessionId,
  options?: {
    includeToolSummaries?: boolean;
    offset?: SafeU64 | null;
    maxBytes?: SafeU64 | null;
  },
): Extract<ClientFrame, { type: "query" }> {
  const offset =
    options?.offset === undefined || options.offset === null
      ? null
      : assertSafeU64(options.offset, "offset");
  const maxBytes =
    options?.maxBytes === undefined || options.maxBytes === null
      ? null
      : assertSafeU64(options.maxBytes, "max_bytes");
  return createQueryFrame(requestId, {
    op: "export_session_markdown",
    session_id: sessionId,
    include_tool_summaries: options?.includeToolSummaries ?? false,
    offset,
    max_bytes: maxBytes,
  });
}

/** Builds a read-only `get_workspace_context_policy` query frame. */
export function createWorkspaceContextPolicyFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_workspace_context_policy",
    session_id: sessionId,
  });
}

/** Builds a `fork_session` command frame with `SafeU64` validation on `up_to_seq`. */
export function createForkSessionFrame(
  requestId: RequestId,
  commandId: CommandId,
  sourceSessionId: SessionId,
  upToSeq: SafeU64,
  title?: string | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "fork_session",
    command_id: commandId,
    source_session_id: sourceSessionId,
    up_to_seq: assertSafeU64(upToSeq, "up_to_seq"),
    title: title ?? null,
  });
}

/** Builds an `edit_and_regenerate` command frame with `SafeU64` validation on `target_user_seq`. */
export function createEditAndRegenerateFrame(
  requestId: RequestId,
  commandId: CommandId,
  sessionId: SessionId,
  targetUserSeq: SafeU64,
  newText: string,
  options?: {
    replyTarget?: ReplyTarget | null;
    mentions?: BotId[];
    attachmentTokens?: AttachmentToken[];
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "edit_and_regenerate",
    command_id: commandId,
    session_id: sessionId,
    target_user_seq: assertSafeU64(targetUserSeq, "target_user_seq"),
    new_text: newText,
    reply_target: options?.replyTarget ?? null,
    mentions: options?.mentions ?? [],
    attachment_tokens: options?.attachmentTokens ?? [],
  });
}

/** Builds a `retry_last_turn` command frame. */
export function createRetryLastTurnFrame(
  requestId: RequestId,
  commandId: CommandId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "retry_last_turn",
    command_id: commandId,
    session_id: sessionId,
  });
}

/** Builds a `delete_session` command frame. */
export function createDeleteSessionFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "delete_session",
    session_id: sessionId,
  });
}

/** Builds a `delete_group_task` command frame with `SafeU64` validation on `expected_rev`. */
export function createDeleteGroupTaskFrame(
  requestId: RequestId,
  taskId: GroupTaskId,
  expectedRev: SafeU64,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "delete_group_task",
    task_id: taskId,
    expected_rev: assertSafeU64(expectedRev, "expected_rev"),
  });
}

function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code <= 0x7f) {
      bytes += 1;
    } else if (code <= 0x7ff) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function hasAnyControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) {
      return true;
    }
  }
  return false;
}

function hasIllegalCommentControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a) || (code >= 0x7f && code <= 0x9f)) {
      return true;
    }
  }
  return false;
}

function validQueueId(id: string): boolean {
  return typeof id === "string" && !!id.trim() && utf8ByteLength(id) <= 64 && !hasAnyControlChar(id);
}

function hasIllegalDraftControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || (code >= 0x7f && code <= 0x9f)) {
      return true;
    }
  }
  return false;
}

function assertValidSessionIdField(sessionId: string, label: string): void {
  if (sessionId.trim().length === 0 || utf8ByteLength(sessionId) > 128 || hasAnyControlChar(sessionId)) {
    throw new RangeError(`Invalid ${label}`);
  }
}

/** Returns true iff `path` is a safe bounded workspace-relative path (no traversal, backslash, or control chars). */
export function isSafeRelativeDiffPath(path: string): boolean {
  if (
    path.length === 0 ||
    utf8ByteLength(path) > MAX_DIFF_ANNOTATION_PATH_BYTES ||
    path.startsWith("/") ||
    path.endsWith("/") ||
    path.includes("\\") ||
    path.includes(":") ||
    hasAnyControlChar(path)
  ) {
    return false;
  }
  const segments = path.split("/");
  return segments.every(
    (seg) => seg.length > 0 && seg !== "." && seg !== ".." && utf8ByteLength(seg) <= 255,
  );
}

/** Returns true iff `value` is a 64-character lowercase hexadecimal SHA-256 digest. */
export function isValidSha256Hex(value: string): boolean {
  return /^[0-9a-f]{64}$/.test(value);
}

/** Fail-closed runtime validator for a single `DiffAnnotationRef`. */
export function assertValidDiffAnnotation(annotation: DiffAnnotationRef, index = 0): void {
  if (!isSafeRelativeDiffPath(annotation.rel_path)) {
    throw new RangeError(`Invalid diff_annotations[${index}].rel_path`);
  }
  if (annotation.hunk_id !== undefined && annotation.hunk_id !== null) {
    if (
      annotation.hunk_id.trim().length === 0 ||
      utf8ByteLength(annotation.hunk_id) > 128 ||
      hasAnyControlChar(annotation.hunk_id)
    ) {
      throw new RangeError(`Invalid diff_annotations[${index}].hunk_id`);
    }
  }
  if (annotation.side !== "old" && annotation.side !== "new") {
    throw new RangeError(`Invalid diff_annotations[${index}].side`);
  }
  if (
    !Number.isInteger(annotation.start_line) ||
    !Number.isInteger(annotation.end_line) ||
    annotation.start_line < 1 ||
    annotation.end_line < annotation.start_line ||
    annotation.end_line > 0xffff_ffff
  ) {
    throw new RangeError(`Invalid diff_annotations[${index}] line range`);
  }
  if (
    annotation.comment.trim().length === 0 ||
    utf8ByteLength(annotation.comment) > MAX_DIFF_ANNOTATION_COMMENT_BYTES ||
    hasIllegalCommentControlChar(annotation.comment)
  ) {
    throw new RangeError(`Invalid diff_annotations[${index}].comment`);
  }
}

/** Builds a `steer_turn` command frame (reuses outer envelope request correlation, zero duplicate `command_id`). */
export function createSteerTurnFrame(
  requestId: RequestId,
  sessionId: SessionId,
  turnId: TurnId,
  text: string,
  attachmentTokens?: AttachmentToken[],
): Extract<ClientFrame, { type: "command" }> {
  const tokens = attachmentTokens ?? [];
  return createCommandFrame(requestId, {
    op: "steer_turn",
    session_id: sessionId,
    turn_id: turnId,
    text,
    ...(tokens.length > 0 ? { attachment_tokens: tokens } : {}),
  });
}

/** Builds a `revert_turn_hunk` command frame guarded by CAS `expected_sha256`. */
export function createRevertTurnHunkFrame(
  requestId: RequestId,
  sessionId: SessionId,
  turnId: TurnId,
  relPath: string,
  hunkIndex: number,
  expectedSha256: Sha256Hex,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "revert_turn_hunk",
    session_id: sessionId,
    turn_id: turnId,
    rel_path: relPath,
    hunk_index: hunkIndex,
    expected_sha256: expectedSha256,
  });
}

/** Builds a read-only `get_session_draft` query frame. */
export function createGetSessionDraftFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_session_draft",
    session_id: sessionId,
  });
}

/** Builds an idempotent `save_session_draft` command frame (no duplicate `command_id`). */
export function createSaveSessionDraftFrame(
  requestId: RequestId,
  sessionId: SessionId,
  text: string,
  options?: {
    attachmentTokens?: AttachmentToken[];
    retainedAttachmentIds?: string[];
    stashedText?: string | null;
    queuedMessages?: PersistedQueuedMessage[];
    baseRevision?: SafeU64;
    windowId?: string;
  },
): Extract<ClientFrame, { type: "command" }> {
  const tokens = options?.attachmentTokens ?? [];
  const retained = options?.retainedAttachmentIds ?? [];
  const stashed = options?.stashedText ?? null;
  return createCommandFrame(requestId, {
    op: "save_session_draft",
    ...(options?.queuedMessages?.length ? { queued_messages: options.queuedMessages } : {}),
    ...(options?.baseRevision !== undefined ? { base_revision: options.baseRevision } : {}),
    ...(options?.windowId !== undefined ? { window_id: options.windowId } : {}),
    session_id: sessionId,
    text,
    ...(tokens.length > 0 ? { attachment_tokens: tokens } : {}),
    ...(retained.length > 0 ? { retained_attachment_ids: retained } : {}),
    ...(stashed !== null ? { stashed_text: stashed } : {}),
  });
}

/** Builds an `app_update` snapshot stream subscription frame. */
export function createAppUpdateSubscribeFrame(
  subscriptionId: SubscriptionId,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(subscriptionId, { kind: "app_update" }, sinceSeq);
}

/** Builds a bounded `query_audit_log` query frame with `SafeU64` validation on `before_ms`. */
export function createQueryAuditLogFrame(
  requestId: RequestId,
  options?: {
    filter?: AuditLogFilter;
    beforeMs?: SafeU64 | null;
    limit?: number;
  },
): Extract<ClientFrame, { type: "query" }> {
  const beforeMs =
    options?.beforeMs === undefined || options.beforeMs === null
      ? null
      : assertSafeU64(options.beforeMs, "before_ms");
  return createQueryFrame(requestId, {
    op: "query_audit_log",
    filter: options?.filter ?? {},
    before_ms: beforeMs,
    limit: options?.limit ?? 50,
  });
}

/** Builds a `save_ui_resume_state` command frame with `SafeU64` validation on `updated_at_ms`. */
export function createSaveUiResumeStateFrame(
  requestId: RequestId,
  state: UiResumeState,
): Extract<ClientFrame, { type: "command" }> {
  assertSafeU64(state.updated_at_ms, "state.updated_at_ms");
  return createCommandFrame(requestId, {
    op: "save_ui_resume_state",
    state,
  });
}

/** Builds a `clean_storage` command frame. */
export function createCleanStorageFrame(
  requestId: RequestId,
  targets: StorageCleanupTarget[],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "clean_storage",
    targets,
  });
}

/** Builds a `refresh_quota_windows` query frame. */
export function createRefreshQuotaWindowsFrame(
  requestId: RequestId,
  backendId?: BackendId | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "refresh_quota_windows",
    ...(backendId !== undefined && backendId !== null ? { backend_id: backendId } : {}),
  });
}

/** Builds a `preview_config_backup_import` query frame. */
export function createPreviewConfigBackupImportFrame(
  requestId: RequestId,
  payloadJson: string,
  mode: ConfigImportMode,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "preview_config_backup_import",
    payload_json: payloadJson,
    mode,
  });
}

/** Builds a `list_stt_models` query frame. */
export function createListSttModelsFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "list_stt_models" });
}

/** Builds a `list_active_runs` query frame. */
export function createListActiveRunsFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "list_active_runs" });
}

/** Builds a `start_stt_model_download` command frame. */
export function createStartSttModelDownloadFrame(
  requestId: RequestId,
  engineId: SttEngineId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "start_stt_model_download",
    engine_id: engineId,
  });
}

/** Builds a `cancel_stt_model_download` command frame. */
export function createCancelSttModelDownloadFrame(
  requestId: RequestId,
  engineId: SttEngineId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "cancel_stt_model_download",
    engine_id: engineId,
  });
}

/** Builds a `delete_stt_model` command frame. */
export function createDeleteSttModelFrame(
  requestId: RequestId,
  engineId: SttEngineId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "delete_stt_model",
    engine_id: engineId,
  });
}

/** Builds a `transcribe_voice` command frame referencing a host-staged `audio_token`. */
export function createTranscribeVoiceFrame(
  requestId: RequestId,
  audioToken: string,
  engineId: SttEngineId,
  options?: {
    sessionId?: SessionId | null;
    workspaceScopeId?: WorkspaceScopeId | null;
    languageHint?: string | null;
    aiPolish?: boolean;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "transcribe_voice",
    audio_token: audioToken,
    engine_id: engineId,
    ...(options?.sessionId !== undefined && options.sessionId !== null
      ? { session_id: options.sessionId }
      : {}),
    ...(options?.workspaceScopeId !== undefined && options.workspaceScopeId !== null
      ? { workspace_scope_id: options.workspaceScopeId }
      : {}),
    ...(options?.languageHint !== undefined && options.languageHint !== null
      ? { language_hint: options.languageHint }
      : {}),
    ...(options?.aiPolish !== undefined ? { ai_polish: options.aiPolish } : {}),
  });
}

/** Builds a `cancel_voice_transcription` command frame. */
export function createCancelVoiceTranscriptionFrame(
  requestId: RequestId,
  audioToken: string,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "cancel_voice_transcription",
    audio_token: audioToken,
  });
}

/** Builds a `stt_model_download` snapshot stream subscription frame. */
export function createSttModelDownloadSubscribeFrame(
  subscriptionId: SubscriptionId,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(subscriptionId, { kind: "stt_model_download" }, sinceSeq);
}

/** Builds an `active_runs` snapshot stream subscription frame. */
export function createActiveRunsSubscribeFrame(
  subscriptionId: SubscriptionId,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(subscriptionId, { kind: "active_runs" }, sinceSeq);
}

/** Builds a `resolve_workspace_git_remote` query frame (`P0-8`). */
export function createResolveWorkspaceGitRemoteFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "resolve_workspace_git_remote",
    workspace_scope_id: workspaceScopeId,
  });
}

/** Builds a `fetch_git_hub_failed_check_logs` query frame (`P0-8`, `max_bytes <= 16 KiB`). */
export function createFetchGitHubFailedCheckLogsFrame(
  requestId: RequestId,
  accountScope: ScmAccountScope,
  repository: string,
  runId: SafeU64,
  maxBytes?: number | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "fetch_git_hub_failed_check_logs",
    account_scope: accountScope,
    repository,
    run_id: assertSafeU64(runId, "run_id"),
    ...(maxBytes !== undefined && maxBytes !== null ? { max_bytes: maxBytes } : {}),
  });
}

/** Builds a `create_git_hub_pull_request` command frame (`P0-8`, host approval required). */
export function createGitHubPullRequestFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  worktreeId: WorktreeId,
  title: string,
  body: string,
  baseBranch: string,
  draft: boolean,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "create_git_hub_pull_request",
    workspace_scope_id: workspaceScopeId,
    worktree_id: worktreeId,
    title,
    body,
    base_branch: baseBranch,
    draft,
  });
}

/** Builds a `watch_git_hub_pull_request` command frame (`P0-8`, `auto_fix_max_attempts <= 2`). */
export function createWatchGitHubPullRequestFrame(
  requestId: RequestId,
  sessionId: SessionId,
  accountScope: ScmAccountScope,
  repository: string,
  prNumber: SafeU64,
  autoFixMaxAttempts: number,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "watch_git_hub_pull_request",
    session_id: sessionId,
    account_scope: accountScope,
    repository,
    pr_number: assertSafeU64(prNumber, "pr_number"),
    auto_fix_max_attempts: autoFixMaxAttempts,
  });
}

/** Builds a `read_workspace_file_chunk` query frame (`P0-10`, `max_bytes <= 32 KiB`). */
export function createReadWorkspaceFileChunkFrame(
  requestId: RequestId,
  sessionId: SessionId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  offsetBytes: SafeU64,
  maxBytes: number,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "read_workspace_file_chunk",
    session_id: sessionId,
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    offset_bytes: assertSafeU64(offsetBytes, "offset_bytes"),
    max_bytes: maxBytes,
  });
}

/** Builds a `begin_workspace_file_write` command frame (`P0-10`, `total_bytes <= 2 MiB`). */
export function createBeginWorkspaceFileWriteFrame(
  requestId: RequestId,
  sessionId: SessionId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  totalBytes: SafeU64,
  expectedSha256?: Sha256Hex | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "begin_workspace_file_write",
    session_id: sessionId,
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    total_bytes: assertSafeU64(totalBytes, "total_bytes"),
    ...(expectedSha256 !== undefined && expectedSha256 !== null
      ? { expected_sha256: expectedSha256 }
      : {}),
  });
}

/** Builds an `append_workspace_file_chunk` command frame (`P0-10`, decoded chunk `<= 32 KiB`). */
export function createAppendWorkspaceFileChunkFrame(
  requestId: RequestId,
  sessionId: SessionId,
  uploadId: WorkspaceUploadId,
  offsetBytes: SafeU64,
  chunkBase64: string,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "append_workspace_file_chunk",
    session_id: sessionId,
    upload_id: uploadId,
    offset_bytes: assertSafeU64(offsetBytes, "offset_bytes"),
    chunk_base64: chunkBase64,
  });
}

/** Builds a `commit_workspace_file_write` command frame (`P0-10`). */
export function createCommitWorkspaceFileWriteFrame(
  requestId: RequestId,
  sessionId: SessionId,
  uploadId: WorkspaceUploadId,
  contentSha256: Sha256Hex,
  expectedSha256?: Sha256Hex | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "commit_workspace_file_write",
    session_id: sessionId,
    upload_id: uploadId,
    content_sha256: contentSha256,
    ...(expectedSha256 !== undefined && expectedSha256 !== null
      ? { expected_sha256: expectedSha256 }
      : {}),
  });
}

/** Builds a `list_managed_processes` query frame (`P0-3`). */
export function createListManagedProcessesFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_managed_processes",
    session_id: sessionId,
  });
}

/** Builds a `read_managed_process_log` query frame (`P0-3`, `max_bytes <= 16 KiB`). */
export function createReadManagedProcessLogFrame(
  requestId: RequestId,
  sessionId: SessionId,
  procId: ManagedProcessId,
  cursor: SafeU64,
  maxBytes?: number | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "read_managed_process_log",
    session_id: sessionId,
    proc_id: procId,
    cursor: assertSafeU64(cursor, "cursor"),
    ...(maxBytes !== undefined && maxBytes !== null ? { max_bytes: maxBytes } : {}),
  });
}

/** Builds a `list_managed_ports` query frame (`P0-3`). */
export function createListManagedPortsFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_managed_ports",
    session_id: sessionId,
  });
}

/** Builds a `start_managed_process` command frame (`P0-3`). */
export function createStartManagedProcessFrame(
  requestId: RequestId,
  sessionId: SessionId,
  workspaceScopeId: WorkspaceScopeId,
  command: string,
  options?: {
    readyPattern?: string | null;
    portHint?: number | null;
    cwdRel?: string | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "start_managed_process",
    session_id: sessionId,
    workspace_scope_id: workspaceScopeId,
    command,
    ...(options?.readyPattern !== undefined && options.readyPattern !== null
      ? { ready_pattern: options.readyPattern }
      : {}),
    ...(options?.portHint !== undefined && options.portHint !== null
      ? { port_hint: options.portHint }
      : {}),
    ...(options?.cwdRel !== undefined && options.cwdRel !== null
      ? { cwd_rel: options.cwdRel }
      : {}),
  });
}

/** Builds a `stop_managed_process` command frame (`P0-3`). */
export function createStopManagedProcessFrame(
  requestId: RequestId,
  sessionId: SessionId,
  procId: ManagedProcessId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "stop_managed_process",
    session_id: sessionId,
    proc_id: procId,
  });
}

/** Runtime envelope check for `ClientFrame`. */
export function isClientFrame(value: unknown): value is ClientFrame {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.type === "string" &&
    CLIENT_FRAME_TYPES.has(candidate.type as ClientFrame["type"])
  );
}

/** Runtime envelope check for `ServerFrame`. */
export function isServerFrame(value: unknown): value is ServerFrame {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  if (
    typeof candidate.type !== "string" ||
    !SERVER_FRAME_TYPES.has(candidate.type as ServerFrame["type"])
  ) {
    return false;
  }
  if (candidate.type === "pong") {
    return (
      typeof candidate.daemon_instance_epoch === "number" &&
      isSafeU64(candidate.daemon_instance_epoch)
    );
  }
  if (candidate.type === "stream_event") {
    return (
      typeof candidate.seq === "number" &&
      isSafeU64(candidate.seq) &&
      typeof candidate.daemon_instance_epoch === "number" &&
      isSafeU64(candidate.daemon_instance_epoch)
    );
  }
  if (candidate.type === "resync_required") {
    return (
      typeof candidate.subscription_id === "string" &&
      typeof candidate.reason === "string" &&
      typeof candidate.current_head_seq === "number" &&
      isSafeU64(candidate.current_head_seq)
    );
  }
  return true;
}

/** Serializes a strongly-typed `ClientFrame` to compact JSON wire text. */
export function encodeClientFrame(frame: ClientFrame): string {
  if (frame.type === "subscribe" && frame.since_seq !== undefined && frame.since_seq !== null) {
    assertSafeU64(frame.since_seq, "since_seq");
  }
  if (frame.type === "query") {
    if (frame.query.op === "read_browser_frame_chunk") {
      assertSafeU64(frame.query.sequence, "sequence");
      assertSafeU64(frame.query.offset, "offset");
      assertSafeU64(frame.query.max_bytes, "max_bytes");
    } else if (
      frame.query.op === "read_attachment_preview" ||
      frame.query.op === "read_avatar"
    ) {
      assertSafeU64(frame.query.offset, "offset");
      assertSafeU64(frame.query.max_bytes, "max_bytes");
    } else if (frame.query.op === "read_timeline_entry_text_chunk") {
      assertValidSessionIdField(frame.query.session_id, "read_timeline_entry_text_chunk.session_id");
      const seq = assertSafeU64(frame.query.seq, "read_timeline_entry_text_chunk.seq");
      const offset = assertSafeU64(frame.query.offset, "read_timeline_entry_text_chunk.offset");
      const maxBytes = assertSafeU64(frame.query.max_bytes, "read_timeline_entry_text_chunk.max_bytes");
      if (seq < 1) {
        throw new RangeError("Invalid read_timeline_entry_text_chunk.seq: must be >= 1");
      }
      if (offset > MAX_ASSISTANT_FULL_TEXT_BYTES) {
        throw new RangeError(
          `Invalid read_timeline_entry_text_chunk.offset: must be <= ${MAX_ASSISTANT_FULL_TEXT_BYTES}`,
        );
      }
      if (maxBytes < MIN_TIMELINE_TEXT_CHUNK_BYTES || maxBytes > MAX_TIMELINE_TEXT_CHUNK_BYTES) {
        throw new RangeError(
          `Invalid read_timeline_entry_text_chunk.max_bytes: must be in [${MIN_TIMELINE_TEXT_CHUNK_BYTES}, ${MAX_TIMELINE_TEXT_CHUNK_BYTES}]`,
        );
      }
    } else if (frame.query.op === "export_session_markdown") {
      if (frame.query.offset !== undefined && frame.query.offset !== null) {
        assertSafeU64(frame.query.offset, "offset");
      }
      if (frame.query.max_bytes !== undefined && frame.query.max_bytes !== null) {
        assertSafeU64(frame.query.max_bytes, "max_bytes");
      }
    } else if (frame.query.op === "get_session_draft") {
      assertValidSessionIdField(frame.query.session_id, "get_session_draft.session_id");
    } else if (frame.query.op === "refresh_quota_windows") {
      if (frame.query.backend_id !== undefined && frame.query.backend_id !== null) {
        assertValidSessionIdField(frame.query.backend_id, "refresh_quota_windows.backend_id");
      }
    } else if (frame.query.op === "query_audit_log") {
      if (frame.query.before_ms !== undefined && frame.query.before_ms !== null) {
        assertSafeU64(frame.query.before_ms, "query_audit_log.before_ms");
      }
      if (
        !Number.isInteger(frame.query.limit) ||
        frame.query.limit < 1 ||
        frame.query.limit > MAX_AUDIT_LOG_PAGE_LIMIT
      ) {
        throw new RangeError(
          `Invalid query_audit_log.limit: expected integer in [1, ${MAX_AUDIT_LOG_PAGE_LIMIT}]`,
        );
      }
      const filter = frame.query.filter;
      if (filter !== undefined && filter !== null) {
        if (filter.session_id !== undefined && filter.session_id !== null) {
          assertValidSessionIdField(filter.session_id, "query_audit_log.filter.session_id");
        }
        if (filter.search !== undefined && filter.search !== null) {
          if (utf8ByteLength(filter.search) > 256 || hasAnyControlChar(filter.search)) {
            throw new RangeError("Invalid query_audit_log.filter.search");
          }
        }
      }
    } else if (frame.query.op === "preview_config_backup_import") {
      if (
        frame.query.payload_json.trim().length === 0 ||
        utf8ByteLength(frame.query.payload_json) > MAX_CONFIG_BACKUP_PAYLOAD_BYTES
      ) {
        throw new RangeError(
          `Invalid preview_config_backup_import.payload_json (max ${MAX_CONFIG_BACKUP_PAYLOAD_BYTES} B)`,
        );
      }
    } else if (frame.query.op === "scan_ecosystem_configs") {
      if (
        frame.query.workspace_scope_id !== undefined &&
        frame.query.workspace_scope_id !== null
      ) {
        assertValidSessionIdField(
          frame.query.workspace_scope_id,
          "scan_ecosystem_configs.workspace_scope_id",
        );
      }
    } else if (frame.query.op === "list_slash_commands") {
      if (
        frame.query.workspace_scope_id !== undefined &&
        frame.query.workspace_scope_id !== null
      ) {
        assertValidSessionIdField(
          frame.query.workspace_scope_id,
          "list_slash_commands.workspace_scope_id",
        );
      }
      if (frame.query.bot_id !== undefined && frame.query.bot_id !== null) {
        assertValidSessionIdField(frame.query.bot_id, "list_slash_commands.bot_id");
      }
    } else if (frame.query.op === "resolve_workspace_git_remote") {
      assertValidSessionIdField(
        frame.query.workspace_scope_id,
        "resolve_workspace_git_remote.workspace_scope_id",
      );
    } else if (frame.query.op === "fetch_git_hub_failed_check_logs") {
      assertValidScmAccountScope(
        frame.query.account_scope,
        "fetch_git_hub_failed_check_logs.account_scope",
      );
      if (!isValidGitHubRepoSlug(frame.query.repository)) {
        throw new RangeError("Invalid fetch_git_hub_failed_check_logs.repository");
      }
      assertSafeU64(frame.query.run_id, "fetch_git_hub_failed_check_logs.run_id");
      if (frame.query.run_id < 1) {
        throw new RangeError("Invalid fetch_git_hub_failed_check_logs.run_id: must be >= 1");
      }
      if (frame.query.max_bytes !== undefined && frame.query.max_bytes !== null) {
        if (
          !Number.isInteger(frame.query.max_bytes) ||
          frame.query.max_bytes < 1 ||
          frame.query.max_bytes > MAX_GITHUB_CHECK_LOG_BYTES
        ) {
          throw new RangeError(
            `Invalid fetch_git_hub_failed_check_logs.max_bytes: expected integer in [1, ${MAX_GITHUB_CHECK_LOG_BYTES}]`,
          );
        }
      }
    } else if (frame.query.op === "read_workspace_file_chunk") {
      assertValidSessionIdField(frame.query.session_id, "read_workspace_file_chunk.session_id");
      assertValidSessionIdField(
        frame.query.workspace_scope_id,
        "read_workspace_file_chunk.workspace_scope_id",
      );
      if (!isSafeRelativeDiffPath(frame.query.rel_path)) {
        throw new RangeError("Invalid read_workspace_file_chunk.rel_path");
      }
      assertSafeU64(frame.query.offset_bytes, "read_workspace_file_chunk.offset_bytes");
      if (frame.query.offset_bytes > MAX_CHUNKED_FILE_BYTES) {
        throw new RangeError(
          `Invalid read_workspace_file_chunk.offset_bytes: exceeds ${MAX_CHUNKED_FILE_BYTES}`,
        );
      }
      if (
        !Number.isInteger(frame.query.max_bytes) ||
        frame.query.max_bytes < 1 ||
        frame.query.max_bytes > MAX_FILE_CHUNK_BYTES
      ) {
        throw new RangeError(
          `Invalid read_workspace_file_chunk.max_bytes: expected integer in [1, ${MAX_FILE_CHUNK_BYTES}]`,
        );
      }
    } else if (
      frame.query.op === "list_managed_processes" ||
      frame.query.op === "list_managed_ports"
    ) {
      assertValidSessionIdField(frame.query.session_id, `${frame.query.op}.session_id`);
    } else if (frame.query.op === "read_managed_process_log") {
      assertValidSessionIdField(frame.query.session_id, "read_managed_process_log.session_id");
      assertValidSessionIdField(frame.query.proc_id, "read_managed_process_log.proc_id");
      assertSafeU64(frame.query.cursor, "read_managed_process_log.cursor");
      if (frame.query.max_bytes !== undefined && frame.query.max_bytes !== null) {
        if (
          !Number.isInteger(frame.query.max_bytes) ||
          frame.query.max_bytes < 1 ||
          frame.query.max_bytes > MAX_MANAGED_PROCESS_LOG_READ_BYTES
        ) {
          throw new RangeError(
            `Invalid read_managed_process_log.max_bytes: expected integer in [1, ${MAX_MANAGED_PROCESS_LOG_READ_BYTES}]`,
          );
        }
      }
    }
  }
  if (frame.type === "command") {
    if (frame.command.op === "send_message") {
      if (frame.command.retire_queued_item_id != null && !validQueueId(frame.command.retire_queued_item_id)) {
        throw new RangeError("Invalid retire_queued_item_id");
      }
      if (frame.command.reply_to !== undefined && frame.command.reply_to !== null) {
        assertSafeU64(frame.command.reply_to.target_seq, "reply_to.target_seq");
      }
      for (const att of frame.command.attachments) {
        if (att.kind === "staged_asset") {
          throw new Error(
            "Inbound send_message.attachments must not contain staged_asset; pass host-minted attachment_tokens instead",
          );
        }
        if (att.kind === "file_ref") {
          assertSafeU64(att.byte_len, "attachments.byte_len");
        }
      }
      if (
        frame.command.diff_annotations !== undefined &&
        frame.command.diff_annotations !== null
      ) {
        if (frame.command.diff_annotations.length > MAX_DIFF_ANNOTATIONS_PER_MESSAGE) {
          throw new RangeError(
            `send_message.diff_annotations exceeds max count ${MAX_DIFF_ANNOTATIONS_PER_MESSAGE}`,
          );
        }
        frame.command.diff_annotations.forEach((ann, idx) => {
          assertValidDiffAnnotation(ann, idx);
        });
      }
    } else if (frame.command.op === "steer_turn") {
      if (
        frame.command.text.trim().length === 0 ||
        utf8ByteLength(frame.command.text) > MAX_STEER_TEXT_BYTES
      ) {
        throw new RangeError(
          `Invalid steer_turn.text: must be non-blank and <= ${MAX_STEER_TEXT_BYTES} UTF-8 bytes`,
        );
      }
      if (
        frame.command.attachment_tokens !== undefined &&
        frame.command.attachment_tokens !== null
      ) {
        if (frame.command.attachment_tokens.length > MAX_STEER_ATTACHMENT_TOKENS) {
          throw new RangeError(
            `steer_turn.attachment_tokens exceeds max count ${MAX_STEER_ATTACHMENT_TOKENS}`,
          );
        }
        for (const tok of frame.command.attachment_tokens) {
          if (tok.trim().length === 0 || hasAnyControlChar(tok)) {
            throw new RangeError("Invalid steer_turn.attachment_tokens entry");
          }
        }
      }
    } else if (frame.command.op === "revert_turn_hunk") {
      if (!isSafeRelativeDiffPath(frame.command.rel_path)) {
        throw new RangeError("Invalid revert_turn_hunk.rel_path");
      }
      if (
        !Number.isInteger(frame.command.hunk_index) ||
        frame.command.hunk_index < 0 ||
        frame.command.hunk_index > 0xffff_ffff
      ) {
        throw new RangeError("Invalid revert_turn_hunk.hunk_index");
      }
      if (!isValidSha256Hex(frame.command.expected_sha256)) {
        throw new RangeError("Invalid revert_turn_hunk.expected_sha256");
      }
    } else if (frame.command.op === "save_session_draft") {
      assertValidSessionIdField(frame.command.session_id, "save_session_draft.session_id");
      const textBytes = utf8ByteLength(frame.command.text);
      if (textBytes > MAX_SESSION_DRAFT_TEXT_BYTES || hasIllegalDraftControlChar(frame.command.text)) {
        throw new RangeError(`Invalid save_session_draft.text (max ${MAX_SESSION_DRAFT_TEXT_BYTES} B)`);
      }
      const stashed = frame.command.stashed_text ?? null;
      const stashedBytes = stashed === null ? 0 : utf8ByteLength(stashed);
      if (stashed !== null && (stashedBytes > MAX_SESSION_DRAFT_STASHED_BYTES || hasIllegalDraftControlChar(stashed))) {
        throw new RangeError(`Invalid save_session_draft.stashed_text (max ${MAX_SESSION_DRAFT_STASHED_BYTES} B)`);
      }
      const queue = frame.command.queued_messages ?? [];
      if (!Array.isArray(queue) || queue.length > MAX_SESSION_DRAFT_QUEUED_MESSAGES) {
        throw new RangeError("Invalid queued_messages");
      }
      const ids = new Set<string>();
      let queuedBytes = 0;
      for (const item of queue) {
        if (!validQueueId(item.id) || ids.has(item.id) || !item.text.trim() ||
            hasIllegalDraftControlChar(item.text) || utf8ByteLength(item.text) > MAX_QUEUED_MESSAGE_TEXT_BYTES ||
            !Number.isSafeInteger(item.created_at_ms) || item.created_at_ms < 0 ||
            !Array.isArray(item.mentions) || item.mentions.length > MAX_QUEUED_MESSAGE_MENTIONS ||
            !item.mentions.every(validQueueId)) {
          throw new RangeError("Invalid queued message");
        }
        ids.add(item.id);
        queuedBytes += utf8ByteLength(item.text);
      }
      if (textBytes + stashedBytes + queuedBytes > MAX_SESSION_DRAFT_COMBINED_BYTES) {
        throw new RangeError(`save_session_draft combined text exceeds ${MAX_SESSION_DRAFT_COMBINED_BYTES} B`);
      }
      const tokens = frame.command.attachment_tokens ?? [];
      const retained = frame.command.retained_attachment_ids ?? [];
      if (tokens.length + retained.length > MAX_SESSION_DRAFT_ATTACHMENTS) {
        throw new RangeError(`save_session_draft exceeds max ${MAX_SESSION_DRAFT_ATTACHMENTS} attachments`);
      }
      for (const tok of tokens) {
        if (tok.trim().length === 0 || utf8ByteLength(tok) > MAX_SESSION_DRAFT_TOKEN_BYTES || hasAnyControlChar(tok)) {
          throw new RangeError("Invalid save_session_draft.attachment_tokens entry");
        }
      }
      for (const attId of retained) {
        if (!isValidSha256Hex(attId)) {
          throw new RangeError("Invalid save_session_draft.retained_attachment_ids entry");
        }
      }
    } else if (
      frame.command.op === "upsert_bot" &&
      frame.command.look_around !== undefined &&
      frame.command.look_around !== null &&
      frame.command.look_around.last_run_at_ms !== undefined &&
      frame.command.look_around.last_run_at_ms !== null
    ) {
      assertSafeU64(frame.command.look_around.last_run_at_ms, "look_around.last_run_at_ms");
    } else if (frame.command.op === "ack_cua_shortcut_ready") {
      assertSafeU64(frame.command.instance_epoch, "instance_epoch");
    } else if (frame.command.op === "annotate_browser_element") {
      assertSafeU64(frame.command.frame_id.target_generation, "frame_id.target_generation");
      assertSafeU64(frame.command.frame_id.document_epoch, "frame_id.document_epoch");
      assertSafeU64(frame.command.frame_id.sequence, "frame_id.sequence");
    } else if (frame.command.op === "dispatch_browser_input") {
      assertSafeU64(frame.command.action.frame_id.target_generation, "action.frame_id.target_generation");
      assertSafeU64(frame.command.action.frame_id.document_epoch, "action.frame_id.document_epoch");
      assertSafeU64(frame.command.action.frame_id.sequence, "action.frame_id.sequence");
    } else if (frame.command.op === "execute_approved_scm_hook") {
      for (const identity of frame.command.verified_identities) {
        assertSafeU64(identity.device_id, "verified_identities.device_id");
        assertSafeU64(identity.inode, "verified_identities.inode");
      }
    } else if (
      frame.command.op === "prepare_service" &&
      frame.command.expected_rev !== undefined &&
      frame.command.expected_rev !== null
    ) {
      assertSafeU64(frame.command.expected_rev, "expected_rev");
    } else if (
      frame.command.op === "update_service" ||
      frame.command.op === "set_service_enabled" ||
      frame.command.op === "delete_service" ||
      frame.command.op === "select_turn_model" ||
      frame.command.op === "update_project" ||
      frame.command.op === "remove_project" ||
      frame.command.op === "disconnect_connector" ||
      frame.command.op === "update_group_task" ||
      frame.command.op === "delete_group_task"
    ) {
      assertSafeU64(frame.command.expected_rev, "expected_rev");
    } else if (frame.command.op === "fork_session") {
      assertSafeU64(frame.command.up_to_seq, "up_to_seq");
    } else if (frame.command.op === "edit_and_regenerate") {
      assertSafeU64(frame.command.target_user_seq, "target_user_seq");
    } else if (
      frame.command.op === "set_keep_awake_mode" &&
      frame.command.ttl_ms !== undefined &&
      frame.command.ttl_ms !== null
    ) {
      assertSafeU64(frame.command.ttl_ms, "ttl_ms");
    } else if (
      frame.command.op === "update_look_around_config" &&
      frame.command.config.last_run_at_ms !== undefined &&
      frame.command.config.last_run_at_ms !== null
    ) {
      assertSafeU64(frame.command.config.last_run_at_ms, "config.last_run_at_ms");
    } else if (
      frame.command.op === "set_context_policy" &&
      frame.command.working_budget_tokens !== undefined &&
      frame.command.working_budget_tokens !== null
    ) {
      assertSafeU64(frame.command.working_budget_tokens, "working_budget_tokens");
    } else if (frame.command.op === "add_mcp_server") {
      if (
        frame.command.idle_timeout_ms !== undefined &&
        frame.command.idle_timeout_ms !== null
      ) {
        assertSafeU64(frame.command.idle_timeout_ms, "idle_timeout_ms");
      }
      if (
        frame.command.max_rss_bytes !== undefined &&
        frame.command.max_rss_bytes !== null
      ) {
        assertSafeU64(frame.command.max_rss_bytes, "max_rss_bytes");
      }
    } else if (
      frame.command.op === "create_skill" &&
      frame.command.lifecycle_hook !== undefined &&
      frame.command.lifecycle_hook !== null
    ) {
      assertSafeU64(frame.command.lifecycle_hook.timeout_ms, "lifecycle_hook.timeout_ms");
    } else if (frame.command.op === "update_app_settings") {
      if (
        frame.command.patch.spend_guardrails !== undefined &&
        frame.command.patch.spend_guardrails !== null
      ) {
        const guardrails = frame.command.patch.spend_guardrails;
        if (
          guardrails.daily_warn_micro_usd !== undefined &&
          guardrails.daily_warn_micro_usd !== null
        ) {
          assertSafeU64(
            guardrails.daily_warn_micro_usd,
            "patch.spend_guardrails.daily_warn_micro_usd",
          );
        }
        if (
          guardrails.daily_hard_cap_micro_usd !== undefined &&
          guardrails.daily_hard_cap_micro_usd !== null
        ) {
          assertSafeU64(
            guardrails.daily_hard_cap_micro_usd,
            "patch.spend_guardrails.daily_hard_cap_micro_usd",
          );
        }
        if (
          guardrails.monthly_hard_cap_micro_usd !== undefined &&
          guardrails.monthly_hard_cap_micro_usd !== null
        ) {
          assertSafeU64(
            guardrails.monthly_hard_cap_micro_usd,
            "patch.spend_guardrails.monthly_hard_cap_micro_usd",
          );
        }
      }
      if (frame.command.patch.voice !== undefined && frame.command.patch.voice !== null) {
        assertValidVoiceSettings(frame.command.patch.voice, "patch.voice");
      }
      if (
        frame.command.patch.native_execution_mode !== undefined &&
        frame.command.patch.native_execution_mode !== null &&
        !isNativeExecutionMode(frame.command.patch.native_execution_mode)
      ) {
        throw new RangeError(
          `Invalid patch.native_execution_mode: ${String(frame.command.patch.native_execution_mode)}`,
        );
      }
    } else if (frame.command.op === "save_ui_resume_state") {
      const state = frame.command.state;
      assertSafeU64(state.updated_at_ms, "save_ui_resume_state.state.updated_at_ms");
      const openIds = state.open_session_ids ?? [];
      if (openIds.length > MAX_UI_RESUME_OPEN_SESSIONS) {
        throw new RangeError(
          `save_ui_resume_state.state.open_session_ids exceeds max ${MAX_UI_RESUME_OPEN_SESSIONS}`,
        );
      }
      if (state.active_session_id !== undefined && state.active_session_id !== null) {
        assertValidSessionIdField(
          state.active_session_id,
          "save_ui_resume_state.state.active_session_id",
        );
      }
      if (state.split_session_id !== undefined && state.split_session_id !== null) {
        assertValidSessionIdField(
          state.split_session_id,
          "save_ui_resume_state.state.split_session_id",
        );
      }
      for (const sid of openIds) {
        assertValidSessionIdField(sid, "save_ui_resume_state.state.open_session_ids[]");
      }
      if (utf8ByteLength(JSON.stringify(state)) > MAX_UI_RESUME_STATE_BYTES) {
        throw new RangeError(
          `save_ui_resume_state.state exceeds max serialized size ${MAX_UI_RESUME_STATE_BYTES} B`,
        );
      }
    } else if (
      frame.command.op === "start_app_update_download" ||
      frame.command.op === "prepare_app_update_restart"
    ) {
      if (
        frame.command.target_version.trim().length === 0 ||
        utf8ByteLength(frame.command.target_version) > 64 ||
        hasAnyControlChar(frame.command.target_version) ||
        frame.command.target_version.includes("/") ||
        frame.command.target_version.includes("\\") ||
        frame.command.target_version.includes("..")
      ) {
        throw new RangeError(`Invalid ${frame.command.op}.target_version`);
      }
      if (!isValidSha256Hex(frame.command.expected_sha256)) {
        throw new RangeError(`Invalid ${frame.command.op}.expected_sha256`);
      }
    } else if (frame.command.op === "clean_storage") {
      if (
        frame.command.targets.length === 0 ||
        frame.command.targets.length > MAX_STORAGE_CLEANUP_TARGETS
      ) {
        throw new RangeError(
          `Invalid clean_storage.targets: expected 1..=${MAX_STORAGE_CLEANUP_TARGETS} targets`,
        );
      }
    } else if (frame.command.op === "apply_config_backup_import") {
      if (
        frame.command.payload_json.trim().length === 0 ||
        utf8ByteLength(frame.command.payload_json) > MAX_CONFIG_BACKUP_PAYLOAD_BYTES
      ) {
        throw new RangeError(
          `Invalid apply_config_backup_import.payload_json (max ${MAX_CONFIG_BACKUP_PAYLOAD_BYTES} B)`,
        );
      }
    } else if (frame.command.op === "apply_ecosystem_import") {
      if (
        frame.command.workspace_scope_id !== undefined &&
        frame.command.workspace_scope_id !== null
      ) {
        assertValidSessionIdField(
          frame.command.workspace_scope_id,
          "apply_ecosystem_import.workspace_scope_id",
        );
      }
      if (
        frame.command.selected_item_ids.length === 0 ||
        frame.command.selected_item_ids.length > MAX_ECOSYSTEM_SELECTED_ITEMS
      ) {
        throw new RangeError(
          `Invalid apply_ecosystem_import.selected_item_ids: expected 1..=${MAX_ECOSYSTEM_SELECTED_ITEMS}`,
        );
      }
      for (const itemId of frame.command.selected_item_ids) {
        assertValidSessionIdField(itemId, "apply_ecosystem_import.selected_item_ids[]");
      }
      if (new Set(frame.command.selected_item_ids).size !== frame.command.selected_item_ids.length) {
        throw new RangeError(
          "Invalid apply_ecosystem_import.selected_item_ids: duplicate item IDs are not permitted",
        );
      }
    } else if (frame.command.op === "expand_slash_command") {
      if (
        frame.command.workspace_scope_id !== undefined &&
        frame.command.workspace_scope_id !== null
      ) {
        assertValidSessionIdField(
          frame.command.workspace_scope_id,
          "expand_slash_command.workspace_scope_id",
        );
      }
      if (frame.command.bot_id !== undefined && frame.command.bot_id !== null) {
        assertValidSessionIdField(frame.command.bot_id, "expand_slash_command.bot_id");
      }
      assertValidSessionIdField(frame.command.command, "expand_slash_command.command");
      const rawArgs = frame.command.raw_arguments ?? "";
      if (utf8ByteLength(rawArgs) > 16_384 || hasIllegalDraftControlChar(rawArgs)) {
        throw new RangeError("Invalid expand_slash_command.raw_arguments");
      }
    } else if (frame.command.op === "transcribe_voice") {
      assertValidAudioToken(frame.command.audio_token, "transcribe_voice.audio_token");
      if (frame.command.session_id !== undefined && frame.command.session_id !== null) {
        assertValidSessionIdField(frame.command.session_id, "transcribe_voice.session_id");
      }
      if (
        frame.command.workspace_scope_id !== undefined &&
        frame.command.workspace_scope_id !== null
      ) {
        assertValidSessionIdField(
          frame.command.workspace_scope_id,
          "transcribe_voice.workspace_scope_id",
        );
      }
      if (frame.command.language_hint !== undefined && frame.command.language_hint !== null) {
        if (!isValidVoiceLanguageHint(frame.command.language_hint)) {
          throw new RangeError(
            `Invalid transcribe_voice.language_hint: ${frame.command.language_hint}`,
          );
        }
      }
    } else if (frame.command.op === "cancel_voice_transcription") {
      assertValidAudioToken(
        frame.command.audio_token,
        "cancel_voice_transcription.audio_token",
      );
    } else if (frame.command.op === "write_pty_input") {
      assertValidSessionIdField(frame.command.pty_session_id, "write_pty_input.pty_session_id");
      if (utf8ByteLength(frame.command.data) > MAX_PTY_INPUT_BYTES) {
        throw new RangeError(
          `write_pty_input.data exceeds MAX_PTY_INPUT_BYTES (${MAX_PTY_INPUT_BYTES} B)`,
        );
      }
    } else if (frame.command.op === "review_proposed_plan") {
      assertValidSessionIdField(frame.command.session_id, "review_proposed_plan.session_id");
      assertValidSessionIdField(frame.command.plan_id, "review_proposed_plan.plan_id");
      if (
        !frame.command.approved &&
        frame.command.transition_to_mode !== undefined &&
        frame.command.transition_to_mode !== null
      ) {
        throw new RangeError(
          "review_proposed_plan.transition_to_mode is only permitted when approved is true",
        );
      }
      if (
        frame.command.host_approval_receipt_id !== undefined &&
        frame.command.host_approval_receipt_id !== null
      ) {
        assertValidSessionIdField(
          frame.command.host_approval_receipt_id,
          "review_proposed_plan.host_approval_receipt_id",
        );
      }
    } else if (frame.command.op === "create_git_hub_pull_request") {
      assertValidSessionIdField(
        frame.command.workspace_scope_id,
        "create_git_hub_pull_request.workspace_scope_id",
      );
      assertValidSessionIdField(
        frame.command.worktree_id,
        "create_git_hub_pull_request.worktree_id",
      );
      if (
        frame.command.title.trim().length === 0 ||
        utf8ByteLength(frame.command.title) > MAX_GITHUB_PR_TITLE_BYTES ||
        hasAnyControlChar(frame.command.title) ||
        containsPlaintextCredential(frame.command.title)
      ) {
        throw new RangeError("Invalid create_git_hub_pull_request.title");
      }
      if (
        utf8ByteLength(frame.command.body) > MAX_GITHUB_PR_BODY_BYTES ||
        hasIllegalDraftControlChar(frame.command.body) ||
        containsPlaintextCredential(frame.command.body)
      ) {
        throw new RangeError("Invalid create_git_hub_pull_request.body");
      }
      if (
        frame.command.base_branch.trim().length === 0 ||
        frame.command.base_branch.startsWith("-") ||
        frame.command.base_branch.includes("..") ||
        hasAnyControlChar(frame.command.base_branch)
      ) {
        throw new RangeError("Invalid create_git_hub_pull_request.base_branch");
      }
    } else if (frame.command.op === "watch_git_hub_pull_request") {
      assertValidSessionIdField(
        frame.command.session_id,
        "watch_git_hub_pull_request.session_id",
      );
      assertValidScmAccountScope(
        frame.command.account_scope,
        "watch_git_hub_pull_request.account_scope",
      );
      if (!isValidGitHubRepoSlug(frame.command.repository)) {
        throw new RangeError("Invalid watch_git_hub_pull_request.repository");
      }
      assertSafeU64(frame.command.pr_number, "watch_git_hub_pull_request.pr_number");
      if (frame.command.pr_number < 1) {
        throw new RangeError("Invalid watch_git_hub_pull_request.pr_number: must be >= 1");
      }
      if (
        !Number.isInteger(frame.command.auto_fix_max_attempts) ||
        frame.command.auto_fix_max_attempts < 0 ||
        frame.command.auto_fix_max_attempts > MAX_GITHUB_AUTO_FIX_ATTEMPTS
      ) {
        throw new RangeError(
          `Invalid watch_git_hub_pull_request.auto_fix_max_attempts: expected integer in [0, ${MAX_GITHUB_AUTO_FIX_ATTEMPTS}]`,
        );
      }
    } else if (frame.command.op === "begin_workspace_file_write") {
      assertValidSessionIdField(
        frame.command.session_id,
        "begin_workspace_file_write.session_id",
      );
      assertValidSessionIdField(
        frame.command.workspace_scope_id,
        "begin_workspace_file_write.workspace_scope_id",
      );
      if (!isSafeRelativeDiffPath(frame.command.rel_path)) {
        throw new RangeError("Invalid begin_workspace_file_write.rel_path");
      }
      assertSafeU64(frame.command.total_bytes, "begin_workspace_file_write.total_bytes");
      if (frame.command.total_bytes > MAX_CHUNKED_FILE_BYTES) {
        throw new RangeError(
          `begin_workspace_file_write.total_bytes exceeds MAX_CHUNKED_FILE_BYTES (${MAX_CHUNKED_FILE_BYTES} B)`,
        );
      }
      if (
        frame.command.expected_sha256 !== undefined &&
        frame.command.expected_sha256 !== null &&
        !isValidSha256Hex(frame.command.expected_sha256)
      ) {
        throw new RangeError("Invalid begin_workspace_file_write.expected_sha256");
      }
    } else if (frame.command.op === "append_workspace_file_chunk") {
      assertValidSessionIdField(
        frame.command.session_id,
        "append_workspace_file_chunk.session_id",
      );
      assertValidSessionIdField(
        frame.command.upload_id,
        "append_workspace_file_chunk.upload_id",
      );
      assertSafeU64(frame.command.offset_bytes, "append_workspace_file_chunk.offset_bytes");
      const decodedBytes = decodedBase64ByteLength(frame.command.chunk_base64);
      if (decodedBytes === null || decodedBytes < 1 || decodedBytes > MAX_FILE_CHUNK_BYTES) {
        throw new RangeError(
          `Invalid append_workspace_file_chunk.chunk_base64: decoded bytes must be in [1, ${MAX_FILE_CHUNK_BYTES}]`,
        );
      }
      if (frame.command.offset_bytes + decodedBytes > MAX_CHUNKED_FILE_BYTES) {
        throw new RangeError(
          `append_workspace_file_chunk exceeds MAX_CHUNKED_FILE_BYTES (${MAX_CHUNKED_FILE_BYTES} B)`,
        );
      }
    } else if (frame.command.op === "commit_workspace_file_write") {
      assertValidSessionIdField(
        frame.command.session_id,
        "commit_workspace_file_write.session_id",
      );
      assertValidSessionIdField(
        frame.command.upload_id,
        "commit_workspace_file_write.upload_id",
      );
      if (
        frame.command.expected_sha256 !== undefined &&
        frame.command.expected_sha256 !== null &&
        !isValidSha256Hex(frame.command.expected_sha256)
      ) {
        throw new RangeError("Invalid commit_workspace_file_write.expected_sha256");
      }
      if (!isValidSha256Hex(frame.command.content_sha256)) {
        throw new RangeError("Invalid commit_workspace_file_write.content_sha256");
      }
    } else if (frame.command.op === "start_managed_process") {
      assertValidSessionIdField(frame.command.session_id, "start_managed_process.session_id");
      assertValidSessionIdField(
        frame.command.workspace_scope_id,
        "start_managed_process.workspace_scope_id",
      );
      if (
        frame.command.command.trim().length === 0 ||
        utf8ByteLength(frame.command.command) > MAX_MANAGED_PROCESS_COMMAND_BYTES ||
        hasAnyControlChar(frame.command.command) ||
        containsPlaintextCredential(frame.command.command)
      ) {
        throw new RangeError("Invalid start_managed_process.command");
      }
      if (frame.command.ready_pattern !== undefined && frame.command.ready_pattern !== null) {
        if (
          frame.command.ready_pattern.length === 0 ||
          utf8ByteLength(frame.command.ready_pattern) > MAX_MANAGED_PROCESS_READY_PATTERN_BYTES ||
          hasAnyControlChar(frame.command.ready_pattern) ||
          containsPlaintextCredential(frame.command.ready_pattern)
        ) {
          throw new RangeError("Invalid start_managed_process.ready_pattern");
        }
      }
      if (frame.command.port_hint !== undefined && frame.command.port_hint !== null) {
        if (
          !Number.isInteger(frame.command.port_hint) ||
          frame.command.port_hint < 1024 ||
          frame.command.port_hint > 65_535
        ) {
          throw new RangeError("Invalid start_managed_process.port_hint");
        }
      }
      if (
        frame.command.cwd_rel !== undefined &&
        frame.command.cwd_rel !== null &&
        frame.command.cwd_rel.length > 0 &&
        !isSafeRelativeDiffPath(frame.command.cwd_rel)
      ) {
        throw new RangeError("Invalid start_managed_process.cwd_rel");
      }
    } else if (frame.command.op === "stop_managed_process") {
      assertValidSessionIdField(frame.command.session_id, "stop_managed_process.session_id");
      assertValidSessionIdField(frame.command.proc_id, "stop_managed_process.proc_id");
    } else if (frame.command.op === "start_hiring_session") {
      if (
        frame.command.role_intent.trim().length === 0 ||
        utf8ByteLength(frame.command.role_intent) > MAX_HIRING_ROLE_INTENT_BYTES ||
        hasIllegalDraftControlChar(frame.command.role_intent) ||
        containsPlaintextCredential(frame.command.role_intent)
      ) {
        throw new RangeError("Invalid start_hiring_session.role_intent");
      }
      if (frame.command.workspace_scope_id !== undefined && frame.command.workspace_scope_id !== null) {
        assertValidSessionIdField(frame.command.workspace_scope_id, "start_hiring_session.workspace_scope_id");
      }
      if (frame.command.target_group_id !== undefined && frame.command.target_group_id !== null) {
        assertValidSessionIdField(frame.command.target_group_id, "start_hiring_session.target_group_id");
      }
      if (frame.command.preferred_backend_id !== undefined && frame.command.preferred_backend_id !== null) {
        assertValidSessionIdField(frame.command.preferred_backend_id, "start_hiring_session.preferred_backend_id");
      }
    } else if (frame.command.op === "send_interview_turn") {
      assertValidSessionIdField(frame.command.hiring_id, "send_interview_turn.hiring_id");
      if (
        (frame.command.text.trim().length === 0 && !frame.command.voice_audio_token) ||
        utf8ByteLength(frame.command.text) > MAX_HIRING_INTERVIEW_TURN_BYTES ||
        hasIllegalDraftControlChar(frame.command.text)
      ) {
        throw new RangeError("Invalid send_interview_turn.text");
      }
      if (frame.command.voice_audio_token !== undefined && frame.command.voice_audio_token !== null) {
        assertValidAudioToken(frame.command.voice_audio_token, "send_interview_turn.voice_audio_token");
      }
    } else if (frame.command.op === "swap_hiring_candidate") {
      assertValidSessionIdField(frame.command.hiring_id, "swap_hiring_candidate.hiring_id");
      if ((frame.command.negative_tags?.length ?? 0) > 6) {
        throw new RangeError("Invalid swap_hiring_candidate.negative_tags");
      }
      if (
        frame.command.note !== undefined &&
        frame.command.note !== null &&
        (utf8ByteLength(frame.command.note) > MAX_HIRING_SWAP_NOTE_BYTES ||
          hasIllegalDraftControlChar(frame.command.note) ||
          containsPlaintextCredential(frame.command.note))
      ) {
        throw new RangeError("Invalid swap_hiring_candidate.note");
      }
    } else if (frame.command.op === "request_hiring_peer_review") {
      assertValidSessionIdField(frame.command.hiring_id, "request_hiring_peer_review.hiring_id");
      if (
        frame.command.reviewer_bot_ids.length === 0 ||
        frame.command.reviewer_bot_ids.length > MAX_HIRING_PEER_REVIEWERS
      ) {
        throw new RangeError("Invalid request_hiring_peer_review.reviewer_bot_ids");
      }
      const seen = new Set<string>();
      for (const botId of frame.command.reviewer_bot_ids) {
        assertValidSessionIdField(botId, "request_hiring_peer_review.reviewer_bot_ids[]");
        if (seen.has(botId)) {
          throw new RangeError("Duplicate reviewer_bot_ids entry");
        }
        seen.add(botId);
      }
      if (
        frame.command.focus_question !== undefined &&
        frame.command.focus_question !== null &&
        (utf8ByteLength(frame.command.focus_question) > MAX_HIRING_FOCUS_QUESTION_BYTES ||
          hasIllegalDraftControlChar(frame.command.focus_question) ||
          containsPlaintextCredential(frame.command.focus_question))
      ) {
        throw new RangeError("Invalid request_hiring_peer_review.focus_question");
      }
    } else if (frame.command.op === "extend_hiring_offer") {
      assertValidSessionIdField(frame.command.command_id, "extend_hiring_offer.command_id");
      assertValidSessionIdField(frame.command.hiring_id, "extend_hiring_offer.hiring_id");
      if (frame.command.persona !== undefined && frame.command.persona !== null) {
        assertValidPersonaOverlay(frame.command.persona, "extend_hiring_offer.persona");
      }
    } else if (frame.command.op === "cancel_hiring_session") {
      assertValidSessionIdField(frame.command.hiring_id, "cancel_hiring_session.hiring_id");
    } else if (frame.command.op === "update_bot_persona") {
      assertValidSessionIdField(frame.command.bot_id, "update_bot_persona.bot_id");
      if (frame.command.expected_persona_rev !== undefined && frame.command.expected_persona_rev !== null) {
        assertSafeU64(frame.command.expected_persona_rev, "update_bot_persona.expected_persona_rev");
      }
      if (frame.command.persona !== undefined && frame.command.persona !== null) {
        assertValidPersonaOverlay(frame.command.persona, "update_bot_persona.persona");
      }
    } else if (frame.command.op === "save_speech_config") {
      if (frame.command.receipt_id !== undefined && frame.command.receipt_id !== null) {
        assertValidSessionIdField(frame.command.receipt_id, "save_speech_config.receipt_id");
      }
    } else if (frame.command.op === "test_speech_route") {
      if (
        frame.command.speaker_id !== undefined &&
        frame.command.speaker_id !== null &&
        (frame.command.speaker_id.trim().length === 0 ||
          utf8ByteLength(frame.command.speaker_id) > MAX_SPEAKER_ID_BYTES ||
          hasAnyControlChar(frame.command.speaker_id) ||
          containsPlaintextCredential(frame.command.speaker_id))
      ) {
        throw new RangeError("Invalid test_speech_route.speaker_id");
      }
    } else if (frame.command.op === "cancel_voice_synthesis") {
      assertValidSessionIdField(frame.command.session_id, "cancel_voice_synthesis.session_id");
      assertSafeU64(frame.command.utterance_seq, "cancel_voice_synthesis.utterance_seq");
    } else if (frame.command.op === "delete_speech_credential") {
      if (!isSpeechCredentialProvider(frame.command.provider)) {
        throw new RangeError(
          `Invalid delete_speech_credential.provider: ${String(frame.command.provider)}`,
        );
      }
    }
  }
  const encoded = JSON.stringify(frame);
  if (utf8ByteLength(encoded) > MAX_UDS_FRAME_BYTES) {
    throw new RangeError(
      `Encoded ClientFrame exceeds MAX_UDS_FRAME_BYTES (${MAX_UDS_FRAME_BYTES} B)`,
    );
  }
  return encoded;
}

function normalizeContextUsageInPlace(value: unknown): void {
  if (typeof value !== "object" || value === null) {
    return;
  }
  const usage = value as Record<string, unknown>;
  if (usage.cache_regression_warning === undefined) {
    usage.cache_regression_warning = false;
  }
}

/** Normalizes optional W32B2 fields on a decoded `ContextUsage` (omitted `cache_regression_warning` -> `false`). */
export function normalizeContextUsage(usage: ContextUsage): ContextUsage {
  return {
    ...usage,
    cache_regression_warning: usage.cache_regression_warning ?? false,
  };
}

/** Parses and envelope-validates a `ServerFrame` from JSON wire text. */
export function decodeServerFrame(raw: string): ServerFrame {
  const parsed: unknown = JSON.parse(raw);
  if (!isServerFrame(parsed)) {
    throw new Error("Invalid ServerFrame wire payload");
  }
  if (
    parsed.type === "query_result" &&
    parsed.result !== null &&
    typeof parsed.result === "object" &&
    parsed.result.op === "session_loaded" &&
    parsed.result.snapshot !== null &&
    typeof parsed.result.snapshot === "object"
  ) {
    normalizeContextUsageInPlace(parsed.result.snapshot.context_usage);
  } else if (
    parsed.type === "command_ack" &&
    parsed.result !== null &&
    typeof parsed.result === "object" &&
    parsed.result.op === "session_context_compacted"
  ) {
    normalizeContextUsageInPlace(parsed.result.before);
    normalizeContextUsageInPlace(parsed.result.after);
  }
  return parsed;
}

export function isPongFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "pong" }> {
  return frame.type === "pong";
}

export function isQueryResultFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "query_result" }> {
  return frame.type === "query_result";
}

export function isCommandAckFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "command_ack" }> {
  return frame.type === "command_ack";
}

export function isStreamEventFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "stream_event" }> {
  return frame.type === "stream_event";
}

export function isResyncRequiredFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "resync_required" }> {
  return frame.type === "resync_required";
}

export function isServerErrorFrame(
  frame: ServerFrame,
): frame is Extract<ServerFrame, { type: "error" }> {
  return frame.type === "error";
}

/** Validates a [`BotVoiceProfile`] against Wave 3.5 range & byte bounds. */
export function isValidBotVoiceProfile(profile: BotVoiceProfile): boolean {
  const rate = profile.speech_rate ?? 0;
  const loudness = profile.loudness_rate ?? 0;
  const emotion = profile.emotion_scale_tenths ?? MIN_BOT_EMOTION_SCALE_TENTHS;
  if (
    !Number.isInteger(rate) ||
    rate < MIN_BOT_SPEECH_RATE ||
    rate > MAX_BOT_SPEECH_RATE ||
    !Number.isInteger(loudness) ||
    loudness < MIN_BOT_LOUDNESS_RATE ||
    loudness > MAX_BOT_LOUDNESS_RATE ||
    !Number.isInteger(emotion) ||
    emotion < MIN_BOT_EMOTION_SCALE_TENTHS ||
    emotion > MAX_BOT_EMOTION_SCALE_TENTHS
  ) {
    return false;
  }
  if (
    profile.speaker_id !== undefined &&
    profile.speaker_id !== null &&
    (profile.speaker_id.trim().length === 0 ||
      utf8ByteLength(profile.speaker_id) > MAX_SPEAKER_ID_BYTES ||
      hasAnyControlChar(profile.speaker_id) ||
      containsPlaintextCredential(profile.speaker_id))
  ) {
    return false;
  }
  if (
    profile.tone_hint !== undefined &&
    profile.tone_hint !== null &&
    (utf8ByteLength(profile.tone_hint) > MAX_BOT_TONE_HINT_BYTES ||
      hasIllegalCommentControlChar(profile.tone_hint) ||
      containsPlaintextCredential(profile.tone_hint))
  ) {
    return false;
  }
  return true;
}

/** Fail-closed runtime validator for orthogonal [`PersonaOverlay`]. */
export function assertValidPersonaOverlay(persona: PersonaOverlay, fieldPrefix = "persona"): void {
  const style = persona.style_markdown ?? "";
  if (
    utf8ByteLength(style) > MAX_PERSONA_STYLE_BYTES ||
    hasIllegalDraftControlChar(style) ||
    containsPlaintextCredential(style)
  ) {
    throw new RangeError(`Invalid ${fieldPrefix}.style_markdown`);
  }
  if (persona.persona_rev !== undefined) {
    assertSafeU64(persona.persona_rev, `${fieldPrefix}.persona_rev`);
  }
  if (
    persona.voice_profile !== undefined &&
    persona.voice_profile !== null &&
    !isValidBotVoiceProfile(persona.voice_profile)
  ) {
    throw new RangeError(`Invalid ${fieldPrefix}.voice_profile`);
  }
}

/** Validates private UDS downlink [`VoiceSynthChunk`] size bounds (`<= 24 KiB` PCM / `<= 32 KiB` Base64). */
export function isValidVoiceSynthChunk(chunk: VoiceSynthChunk): boolean {
  if (
    chunk.session_id.trim().length === 0 ||
    utf8ByteLength(chunk.session_id) > MAX_SPEAKER_ID_BYTES ||
    hasAnyControlChar(chunk.session_id) ||
    !isSafeU64(chunk.utterance_seq) ||
    !Number.isInteger(chunk.sample_rate_hz) ||
    chunk.sample_rate_hz < 8_000 ||
    chunk.sample_rate_hz > 48_000 ||
    chunk.channels !== VOICE_SYNTH_CHANNELS ||
    chunk.bits_per_sample !== VOICE_SYNTH_BITS_PER_SAMPLE ||
    !Number.isInteger(chunk.pcm_byte_len) ||
    chunk.pcm_byte_len < 0 ||
    chunk.pcm_byte_len > MAX_VOICE_SYNTH_PCM_BYTES ||
    chunk.pcm_byte_len % 2 !== 0 ||
    chunk.pcm_base64.length > MAX_VOICE_SYNTH_BASE64_BYTES
  ) {
    return false;
  }
  if (chunk.pcm_byte_len === 0) {
    return chunk.is_final && chunk.pcm_base64.length === 0;
  }
  const decoded = decodedBase64ByteLength(chunk.pcm_base64);
  return decoded === chunk.pcm_byte_len;
}

/** Builds a `get_active_hiring_session` query frame (`10s` read bucket). */
export function createGetActiveHiringSessionFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "get_active_hiring_session" });
}

/** Builds a `get_speech_config` query frame (`10s` read bucket). */
export function createGetSpeechConfigFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "get_speech_config" });
}

/** Builds an append-only `hiring` stream subscription frame. */
export function createHiringSubscribeFrame(
  subscriptionId: SubscriptionId,
  hiringId: HiringId,
  sinceSeq?: SafeU64 | null,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(subscriptionId, { kind: "hiring", hiring_id: hiringId }, sinceSeq);
}

/** Builds a `start_hiring_session` command frame (`30s` execution bucket). */
export function createStartHiringSessionFrame(
  requestId: RequestId,
  roleIntent: string,
  options?: {
    workspaceScopeId?: WorkspaceScopeId | null;
    targetGroupId?: GroupId | null;
    preferredBackendId?: BackendId | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "start_hiring_session",
    role_intent: roleIntent,
    workspace_scope_id: options?.workspaceScopeId ?? null,
    target_group_id: options?.targetGroupId ?? null,
    preferred_backend_id: options?.preferredBackendId ?? null,
  });
}

/** Builds a `send_interview_turn` command frame (`30s` execution bucket). */
export function createSendInterviewTurnFrame(
  requestId: RequestId,
  hiringId: HiringId,
  text: string,
  options?: {
    voiceAudioToken?: string | null;
    speakReply?: boolean;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "send_interview_turn",
    hiring_id: hiringId,
    text,
    voice_audio_token: options?.voiceAudioToken ?? null,
    speak_reply: options?.speakReply ?? false,
  });
}

/** Builds a `swap_hiring_candidate` command frame (`30s` execution bucket). */
export function createSwapHiringCandidateFrame(
  requestId: RequestId,
  hiringId: HiringId,
  negativeTags: CandidateRejectTag[] = [],
  note?: string | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "swap_hiring_candidate",
    hiring_id: hiringId,
    negative_tags: negativeTags,
    note: note ?? null,
  });
}

/** Builds a `request_hiring_peer_review` command frame (`30s` execution bucket). */
export function createRequestHiringPeerReviewFrame(
  requestId: RequestId,
  hiringId: HiringId,
  reviewerBotIds: BotId[],
  focusQuestion?: string | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "request_hiring_peer_review",
    hiring_id: hiringId,
    reviewer_bot_ids: reviewerBotIds,
    focus_question: focusQuestion ?? null,
  });
}

/** Builds an `extend_hiring_offer` command frame (`10s` control bucket, idempotent via `command_id`). */
export function createExtendHiringOfferFrame(
  requestId: RequestId,
  commandId: CommandId,
  hiringId: HiringId,
  options?: {
    displayName?: string | null;
    workSoulOverride?: string | null;
    persona?: PersonaOverlay | null;
    targetGroupId?: GroupId | null;
    fallbackChainId?: FallbackChainId | null;
    capabilityOverrides?: CapabilityOverride[];
    importInterviewSummary?: boolean;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "extend_hiring_offer",
    command_id: commandId,
    hiring_id: hiringId,
    display_name: options?.displayName ?? null,
    work_soul_override: options?.workSoulOverride ?? null,
    persona: options?.persona ?? null,
    target_group_id: options?.targetGroupId ?? null,
    fallback_chain_id: options?.fallbackChainId ?? null,
    capability_overrides: options?.capabilityOverrides ?? [],
    import_interview_summary: options?.importInterviewSummary ?? false,
  });
}

/** Builds a `cancel_hiring_session` command frame (`10s` control bucket). */
export function createCancelHiringSessionFrame(
  requestId: RequestId,
  hiringId: HiringId,
  reason: HiringCancelReason,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "cancel_hiring_session",
    hiring_id: hiringId,
    reason,
  });
}

/** Builds an `update_bot_persona` command frame (`10s` control bucket, CAS via `expected_persona_rev`). */
export function createUpdateBotPersonaFrame(
  requestId: RequestId,
  botId: BotId,
  persona: PersonaOverlay | null,
  expectedPersonaRev?: SafeU64 | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "update_bot_persona",
    bot_id: botId,
    expected_persona_rev:
      expectedPersonaRev === undefined || expectedPersonaRev === null
        ? null
        : assertSafeU64(expectedPersonaRev, "expected_persona_rev"),
    persona,
  });
}

/** Builds a `prepare_speech_credential` command frame (`10s` control bucket). */
export function createPrepareSpeechCredentialFrame(
  requestId: RequestId,
  provider: SpeechCredentialProvider,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "prepare_speech_credential",
    provider,
  });
}

/** Builds a `save_speech_config` command frame (`10s` control bucket). */
export function createSaveSpeechConfigFrame(
  requestId: RequestId,
  patch: SpeechConfigPatch,
  receiptId?: CredentialReceiptId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "save_speech_config",
    receipt_id: receiptId ?? null,
    patch,
  });
}

/** Builds a `test_speech_route` command frame (`15s` probe bucket). */
export function createTestSpeechRouteFrame(
  requestId: RequestId,
  kind: SpeechRouteTestKind,
  options?: {
    ttsResourceId?: DoubaoTtsResourceId | null;
    speakerId?: string | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "test_speech_route",
    kind,
    tts_resource_id: options?.ttsResourceId ?? null,
    speaker_id: options?.speakerId ?? null,
  });
}

/** Builds a `cancel_voice_synthesis` command frame (`10s` control bucket). */
export function createCancelVoiceSynthesisFrame(
  requestId: RequestId,
  sessionId: string,
  utteranceSeq: SafeU64,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "cancel_voice_synthesis",
    session_id: sessionId,
    utterance_seq: assertSafeU64(utteranceSeq, "utterance_seq"),
  });
}

/** Builds a `delete_speech_credential` command frame (`10s` Keychain control bucket). */
export function createDeleteSpeechCredentialFrame(
  requestId: RequestId,
  provider: SpeechCredentialProvider,
): Extract<ClientFrame, { type: "command" }> {
  if (!isSpeechCredentialProvider(provider)) {
    throw new RangeError(`Invalid delete_speech_credential.provider: ${String(provider)}`);
  }
  return createCommandFrame(requestId, {
    op: "delete_speech_credential",
    provider,
  });
}

// ---------------------------------------------------------------------------
// Demo v3.8 / ADE-CORE-P1A Frame Builders
// ---------------------------------------------------------------------------

export function createGetGitWorkingStatusFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_git_working_status",
    workspace_scope_id: workspaceScopeId,
  });
}

export function createGetGitWorkingDiffFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  staged = false,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_git_working_diff",
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    staged,
  });
}

export function createListGitBranchesFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  limit?: number | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_git_branches",
    workspace_scope_id: workspaceScopeId,
    limit: limit ?? null,
  });
}

export function createGetGitCommitLogFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  options?: { cursor?: string | null; limit?: number | null },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_git_commit_log",
    workspace_scope_id: workspaceScopeId,
    cursor: options?.cursor ?? null,
    limit: options?.limit ?? null,
  });
}

export function createListGitStashesFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_git_stashes",
    workspace_scope_id: workspaceScopeId,
  });
}

export function createQuickOpenFilesFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  query: string,
  options?: { limit?: number | null; activeSessionId?: SessionId | null },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "quick_open_files",
    workspace_scope_id: workspaceScopeId,
    query,
    limit: options?.limit ?? null,
    active_session_id: options?.activeSessionId ?? null,
  });
}

export function createSearchWorkspaceCodeFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  query: string,
  options?: {
    isRegex?: boolean;
    caseSensitive?: boolean;
    includeGlob?: string | null;
    excludeGlob?: string | null;
    maxMatches?: number | null;
  },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "search_workspace_code",
    workspace_scope_id: workspaceScopeId,
    query,
    is_regex: options?.isRegex ?? false,
    case_sensitive: options?.caseSensitive ?? false,
    include_glob: options?.includeGlob ?? null,
    exclude_glob: options?.excludeGlob ?? null,
    max_matches: options?.maxMatches ?? null,
  });
}

export function createGetWorkspaceDiagnosticsFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_workspace_diagnostics",
    workspace_scope_id: workspaceScopeId,
  });
}

export function createWorkspaceDiagnosticsSubscribeFrame(
  subscriptionId: SubscriptionId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "subscribe" }> {
  return createSubscribeFrame(
    subscriptionId,
    { kind: "workspace_diagnostics", workspace_scope_id: workspaceScopeId },
    null,
  );
}

export function createInspectWorkspaceEntryForTrashFrame(
  requestId: RequestId,
  sessionId: SessionId,
  scopeId: WorkspaceScopeId,
  relPath: string,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "inspect_workspace_entry_for_trash",
    session_id: sessionId,
    scope_id: scopeId,
    rel_path: relPath,
  });
}

export function createSwitchGitBranchFrame(
  requestId: RequestId,
  sessionId: SessionId,
  workspaceScopeId: WorkspaceScopeId,
  branchName: string,
  stashDirty = false,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "switch_git_branch",
    session_id: sessionId,
    workspace_scope_id: workspaceScopeId,
    branch_name: branchName,
    stash_dirty: stashDirty,
  });
}

export function createCreateGitBranchFrame(
  requestId: RequestId,
  sessionId: SessionId,
  workspaceScopeId: WorkspaceScopeId,
  branchName: string,
  options?: { startPoint?: string | null; checkout?: boolean },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "create_git_branch",
    session_id: sessionId,
    workspace_scope_id: workspaceScopeId,
    branch_name: branchName,
    start_point: options?.startPoint ?? null,
    checkout: options?.checkout ?? false,
  });
}

export function createStageGitPathsFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPaths: string[],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "stage_git_paths",
    workspace_scope_id: workspaceScopeId,
    rel_paths: relPaths,
  });
}

export function createUnstageGitPathsFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPaths: string[],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "unstage_git_paths",
    workspace_scope_id: workspaceScopeId,
    rel_paths: relPaths,
  });
}

export function createApplyGitHunkIndexFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  hunkPatch: string,
  expectedFileSha256: Sha256Hex,
  reverse = false,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "apply_git_hunk_index",
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    hunk_patch: hunkPatch,
    reverse,
    expected_file_sha256: expectedFileSha256,
  });
}

export function createDiscardGitWorkingPathsFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPaths: string[],
  hostApprovalReceiptId?: ApprovalReceiptId | null,
  includeUntracked = false,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "discard_git_working_paths",
    workspace_scope_id: workspaceScopeId,
    rel_paths: relPaths,
    include_untracked: includeUntracked,
    host_approval_receipt_id: hostApprovalReceiptId ?? null,
  });
}

export function createCreateGitCommitFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  message: string,
  options?: {
    amend?: boolean;
    skipHooks?: boolean;
    hookApprovalReceiptId?: ApprovalReceiptId | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "create_git_commit",
    workspace_scope_id: workspaceScopeId,
    message,
    amend: options?.amend ?? false,
    skip_hooks: options?.skipHooks ?? false,
    hook_approval_receipt_id: options?.hookApprovalReceiptId ?? null,
  });
}

export function createRunGitStashOpFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  stashOp: GitStashOp,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "run_git_stash_op",
    workspace_scope_id: workspaceScopeId,
    stash_op: stashOp,
  });
}

export function createRunGitSyncOpFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  syncOp: GitSyncOp,
  hostApprovalReceiptId?: ApprovalReceiptId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "run_git_sync_op",
    workspace_scope_id: workspaceScopeId,
    sync_op: syncOp,
    host_approval_receipt_id: hostApprovalReceiptId ?? null,
  });
}

export function createDraftGitCommitIntentFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "draft_git_commit_intent",
    workspace_scope_id: workspaceScopeId,
  });
}

export function createCreateWorkspaceEntryFrame(
  requestId: RequestId,
  sessionId: SessionId,
  scopeId: WorkspaceScopeId,
  relPath: string,
  kind: WorkspaceEntryKind,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "create_workspace_entry",
    session_id: sessionId,
    scope_id: scopeId,
    rel_path: relPath,
    kind,
  });
}

export function createRenameWorkspaceEntryFrame(
  requestId: RequestId,
  sessionId: SessionId,
  scopeId: WorkspaceScopeId,
  fromRelPath: string,
  toRelPath: string,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "rename_workspace_entry",
    session_id: sessionId,
    scope_id: scopeId,
    from_rel_path: fromRelPath,
    to_rel_path: toRelPath,
  });
}

// Demo v3.8 Wave 1B (item:692): Session × ContextEpoch lossless in-place session rotation

/** Default context usage percentage that triggers a rotation reminder (`50..=90`). */
export const DEFAULT_EPOCH_THRESHOLD_PCT = 70 as const;
/** Minimum permitted `EpochRotationPolicy.threshold_pct`. */
export const MIN_EPOCH_THRESHOLD_PCT = 50 as const;
/** Maximum permitted `EpochRotationPolicy.threshold_pct`. */
export const MAX_EPOCH_THRESHOLD_PCT = 90 as const;
/** Maximum permitted `EpochRotationPolicy.turn_limit`. */
export const MAX_EPOCH_TURN_LIMIT = 500 as const;
/** Maximum number of bots accepted in `EpochRotationScope::SelectedBots`. */
export const MAX_EPOCH_SELECTED_BOTS = 32 as const;
/** Maximum UTF-8 byte length permitted for `focus_hint`. */
export const MAX_EPOCH_FOCUS_HINT_BYTES = 1_024 as const;
/** Maximum UTF-8 byte length permitted for `carry_over_prompt`. */
export const MAX_EPOCH_CARRY_OVER_PROMPT_BYTES = 16_384 as const;
/** Maximum UTF-8 byte length permitted for `EpochManageAction::Rename.title`. */
export const MAX_EPOCH_TITLE_BYTES = 128 as const;
/** Maximum UTF-8 byte length permitted for suggestion / status `reason` strings. */
export const MAX_EPOCH_REASON_BYTES = 512 as const;
/** Maximum serialized byte size of a single v3.8 session-rotation response (`48 KiB`). */
export const MAX_EPOCH_RESPONSE_PAYLOAD_BYTES = 49_152 as const;
/** Maximum basis points for `RotationConfirmSuggested.confidence_bps` (`10_000` = `100.00%`). */
export const MAX_EPOCH_CONFIDENCE_BPS = 10_000 as const;

export function createListContextEpochsFrame(
  requestId: RequestId,
  sessionId: SessionId,
  includeArchived = false,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_context_epochs",
    session_id: sessionId,
    include_archived: includeArchived,
  });
}

export function createGetEpochCapsuleFrame(
  requestId: RequestId,
  sessionId: SessionId,
  capsuleId: UuidV7,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_epoch_capsule",
    session_id: sessionId,
    capsule_id: capsuleId,
  });
}

export function createGetEpochPolicyFrame(
  requestId: RequestId,
  sessionId?: SessionId | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_epoch_policy",
    session_id: sessionId ?? null,
  });
}

export function createRotateContextEpochFrame(
  requestId: RequestId,
  commandId: CommandId,
  sessionId: SessionId,
  scope: EpochRotationScope,
  options?: {
    inheritMode?: EpochInheritMode;
    focusHint?: string | null;
    triggerSource?: EpochTriggerSource;
    carryOverPrompt?: string | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "rotate_context_epoch",
    command_id: commandId,
    session_id: sessionId,
    scope,
    inherit_mode: options?.inheritMode ?? "handoff_capsule",
    focus_hint: options?.focusHint ?? null,
    trigger_source: options?.triggerSource ?? "manual_ui",
    carry_over_prompt: options?.carryOverPrompt ?? null,
  });
}

export function createUndoEpochRotationFrame(
  requestId: RequestId,
  commandId: CommandId,
  sessionId: SessionId,
  rotationId: UuidV7,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "undo_epoch_rotation",
    command_id: commandId,
    session_id: sessionId,
    rotation_id: rotationId,
  });
}

export function createUpdateEpochCapsuleFrame(
  requestId: RequestId,
  sessionId: SessionId,
  capsuleId: UuidV7,
  expectedRevision: SafeU64,
  digest: EpochCapsuleDigest,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "update_epoch_capsule",
    session_id: sessionId,
    capsule_id: capsuleId,
    expected_revision: expectedRevision,
    digest,
  });
}

export function createSetEpochPolicyFrame(
  requestId: RequestId,
  policy: EpochRotationPolicy,
  sessionId?: SessionId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "set_epoch_policy",
    session_id: sessionId ?? null,
    policy,
  });
}

export function createManageContextEpochFrame(
  requestId: RequestId,
  sessionId: SessionId,
  contextEpochId: UuidV7,
  action: EpochManageAction,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "manage_context_epoch",
    session_id: sessionId,
    context_epoch_id: contextEpochId,
    action,
  });
}

// ADE-CORE-P1B/P1C + D61 operational bounds & frame constructors
export const MAX_EXTERNAL_MCP_SERVERS = 64 as const;
export const MAX_USER_HOOKS = 64 as const;
export const MAX_HOOK_ARGS = 32 as const;
export const MIN_HOOK_TIMEOUT_MS = 100 as const;
export const DEFAULT_HOOK_TIMEOUT_MS = 5_000 as const;
export const MAX_HOOK_TIMEOUT_MS = 30_000 as const;
export const MAX_HOOK_SYNTHESIS_PROMPT_BYTES = 4_096 as const;
export const MAX_ASK_WIZARD_QUESTIONS = 4 as const;
export const MIN_ASK_WIZARD_OPTIONS = 2 as const;
export const MAX_ASK_WIZARD_OPTIONS = 4 as const;
export const MAX_ASK_WIZARD_TEXT_BYTES = 2_048 as const;
export const MAX_QUESTION_BUBBLE_TEXT_BYTES = 2_048 as const;
export const MAX_GROUP_TASK_FORCE_REASON_BYTES = 512 as const;
export const MAX_CLI_INTEROP_SUMMARY_BYTES = 4_096 as const;
export const MAX_CLI_MANIFEST_JSON_BYTES = 16_384 as const;

export function createListExternalMcpServersFrame(
  requestId: RequestId,
  workspaceScopeId?: WorkspaceScopeId | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_external_mcp_servers",
    workspace_scope_id: workspaceScopeId ?? null,
  });
}

export function createUpsertExternalMcpServerFrame(
  requestId: RequestId,
  input: McpServerDraftInput,
  hostApprovalReceiptId?: ApprovalReceiptId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "upsert_external_mcp_server",
    input,
    host_approval_receipt_id: hostApprovalReceiptId ?? null,
  });
}

export function createStartMcpOAuthFrame(
  requestId: RequestId,
  serverId: McpServerId,
  redirectUri: string,
  extraScopes: string[] = [],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "start_mcp_oauth",
    server_id: serverId,
    redirect_uri: redirectUri,
    extra_scopes: extraScopes,
  });
}

export function createListUserHooksFrame(
  requestId: RequestId,
  workspaceScopeId?: WorkspaceScopeId | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_user_hooks",
    workspace_scope_id: workspaceScopeId ?? null,
  });
}

export function createUpsertUserHookFrame(
  requestId: RequestId,
  spec: UserToolHookSpec,
  hostApprovalReceiptId?: ApprovalReceiptId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "upsert_user_hook",
    spec,
    host_approval_receipt_id: hostApprovalReceiptId ?? null,
  });
}

export function createSubmitAskWizardFrame(
  requestId: RequestId,
  wizardId: UuidV7,
  answers: AskWizardDraftAnswer[],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "submit_ask_wizard",
    wizard_id: wizardId,
    answers,
  });
}

export function createAnswerQuestionBubbleFrame(
  requestId: RequestId,
  bubbleId: UuidV7,
  bubbleEpoch: SafeU64,
  answerText: string,
  evidenceRefs: WizardContextRef[] = [],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "answer_question_bubble",
    bubble_id: bubbleId,
    bubble_epoch: assertSafeU64(bubbleEpoch, "bubble_epoch"),
    answer_text: answerText,
    evidence_refs: evidenceRefs,
  });
}

export function createSwitchToCliPtyFrame(
  requestId: RequestId,
  sessionId: SessionId,
  botId: BotId,
  options?: { manifestId?: string | null; cols?: number | null; rows?: number | null },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "switch_to_cli_pty",
    session_id: sessionId,
    bot_id: botId,
    manifest_id: options?.manifestId ?? null,
    cols: options?.cols ?? null,
    rows: options?.rows ?? null,
  });
}

export function createUpsertCliAdapterManifestFrame(
  requestId: RequestId,
  manifest: CliAdapterManifest,
  hostApprovalReceiptId?: ApprovalReceiptId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "upsert_cli_adapter_manifest",
    manifest,
    host_approval_receipt_id: hostApprovalReceiptId ?? null,
  });
}

// ADE-CORE-P2 operational bounds & frame constructors
export const MAX_LIVE_LSPS = 2 as const;
export const MAX_LSP_LOCATIONS = 256 as const;
export const MAX_LSP_HOVER_BYTES = 16_384 as const;
export const MAX_REPO_MAP_TOKENS = 1_024 as const;
export const MAX_REPO_MAP_STATIC_TOKENS = 600 as const;
export const MAX_REPO_MAP_DYNAMIC_TOKENS = 400 as const;
export const MAX_REPO_MAP_BYTES = 16_384 as const;
export const MAX_REPO_MAP_MENTIONED_PATHS = 64 as const;
export const MAX_VERIFY_PULSE_CARDS = 32 as const;
export const MAX_VERIFY_PULSE_RENDERED_BYTES = 2_048 as const;
export const MAX_MULTI_SELECTED_ELEMENTS = 8 as const;
export const MAX_BRUSH_STROKES = 64 as const;
export const MAX_BRUSH_POINTS_PER_STROKE = 256 as const;
export const MAX_BRUSH_COORD_PERMILLE = 1_000 as const;
export const MAX_CURSOR_TRACE_SAMPLES = 200 as const;
export const MIN_SEMANTIC_KEYFRAMES = 3 as const;
export const MAX_SEMANTIC_KEYFRAMES = 6 as const;
export const MAX_CURSOR_TRACE_DURATION_MS = 10_000 as const;
export const MIN_WORKTREE_POOL_SLOTS = 2 as const;
export const MAX_WORKTREE_POOL_SLOTS = 3 as const;
export const MAX_LINKED_WORKSPACE_ROOTS = 8 as const;
export const MAX_UNIFIED_THREADS_LIMIT = 100 as const;
export const MAX_CSS_MUTATIONS_PER_REQUEST = 32 as const;
export const MAX_DOCTOR_CHECKS = 16 as const;
export const MAX_ACCOUNT_PROFILES = 64 as const;
export const MAX_SECRET_REF_URI_BYTES = 256 as const;
export const MAX_ACCOUNT_LABEL_BYTES = 128 as const;
export const MAX_WINDOW_ID_BYTES = 128 as const;
export const SECRET_LEASE_TTL_MS = 300_000 as const;

export function createLspGotoDefinitionFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  position: LspPosition,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "lsp_goto_definition",
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    position,
  });
}

export function createLspHoverFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  position: LspPosition,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "lsp_hover",
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    position,
  });
}

export function createLspFindReferencesFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  relPath: string,
  position: LspPosition,
  includeDeclaration = false,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "lsp_find_references",
    workspace_scope_id: workspaceScopeId,
    rel_path: relPath,
    position,
    include_declaration: includeDeclaration,
  });
}

export function createGetRepoMapFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  options?: { sessionId?: SessionId | null; mentionedPaths?: string[] },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_repo_map",
    workspace_scope_id: workspaceScopeId,
    session_id: options?.sessionId ?? null,
    mentioned_paths: options?.mentionedPaths ?? [],
  });
}

export function createGetLspHostStatusFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "get_lsp_host_status" });
}

export function createGetVerifyPulseFrame(
  requestId: RequestId,
  sessionId: SessionId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_verify_pulse",
    session_id: sessionId,
  });
}

export function createGetShadowPrecompactStatusFrame(
  requestId: RequestId,
  sessionId: SessionId,
  botId?: BotId | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_shadow_precompact_status",
    session_id: sessionId,
    bot_id: botId ?? null,
  });
}

export function createPickBrowserElementFrame(
  requestId: RequestId,
  sessionId: SessionId,
  frameId: FrameId,
  point: ImagePoint,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "pick_browser_element",
    session_id: sessionId,
    frame_id: frameId,
    point,
  });
}

export function createPreviewBrowserCssEditsFrame(
  requestId: RequestId,
  sessionId: SessionId,
  expectedDocumentEpoch: SafeU64,
  edits: CssStyleMutation[],
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "preview_browser_css_edits",
    session_id: sessionId,
    expected_document_epoch: assertSafeU64(expectedDocumentEpoch, "expected_document_epoch"),
    edits,
  });
}

export function createRevertBrowserCssEditsFrame(
  requestId: RequestId,
  sessionId: SessionId,
  expectedDocumentEpoch: SafeU64,
  target: CssRevertTarget,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "revert_browser_css_edits",
    session_id: sessionId,
    expected_document_epoch: assertSafeU64(expectedDocumentEpoch, "expected_document_epoch"),
    target,
  });
}

export function createSubmitVisualAnnotationBundleFrame(
  requestId: RequestId,
  sessionId: SessionId,
  bundle: MultiElementAnnotationBundle,
  humanConfirmed: boolean,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "submit_visual_annotation_bundle",
    session_id: sessionId,
    bundle,
    human_confirmed: humanConfirmed,
  });
}

export function createGetWorktreePoolStatusFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "get_worktree_pool_status",
    workspace_scope_id: workspaceScopeId,
  });
}

export function createWarmWorktreePoolFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  targetSlots?: number | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "warm_worktree_pool",
    workspace_scope_id: workspaceScopeId,
    target_slots: targetSlots ?? null,
  });
}

export function createReleaseWorktreePoolSlotFrame(
  requestId: RequestId,
  workspaceScopeId: WorkspaceScopeId,
  worktreeId: WorktreeId,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "release_worktree_pool_slot",
    workspace_scope_id: workspaceScopeId,
    worktree_id: worktreeId,
  });
}

export function createCloneRepositoryFrame(
  requestId: RequestId,
  cloneId: UuidV7,
  repositoryUrl: string,
  parentWorkspaceScopeId: WorkspaceScopeId,
  targetDirName: string,
  shallow = false,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "clone_repository",
    clone_id: cloneId,
    repository_url: repositoryUrl,
    parent_workspace_scope_id: parentWorkspaceScopeId,
    target_dir_name: targetDirName,
    shallow,
  });
}

export function createListWorkspaceSetsFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "list_workspace_sets" });
}

export function createUpsertWorkspaceSetFrame(
  requestId: RequestId,
  displayName: string,
  primaryScopeId: WorkspaceScopeId,
  linkedRoots: LinkedWorkspaceRoot[] = [],
  setId?: UuidV7 | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "upsert_workspace_set",
    set_id: setId ?? null,
    display_name: displayName,
    primary_scope_id: primaryScopeId,
    linked_roots: linkedRoots,
  });
}

export function createDeleteWorkspaceSetFrame(
  requestId: RequestId,
  setId: UuidV7,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "delete_workspace_set",
    set_id: setId,
  });
}

export function createListUnifiedThreadsFrame(
  requestId: RequestId,
  options?: {
    statusFacet?: ThreadStatusFacet | null;
    workspaceScopeId?: WorkspaceScopeId | null;
    backendId?: BackendId | null;
    cursor?: string | null;
    limit?: number | null;
  },
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_unified_threads",
    status_facet: options?.statusFacet ?? null,
    workspace_scope_id: options?.workspaceScopeId ?? null,
    backend_id: options?.backendId ?? null,
    cursor: options?.cursor ?? null,
    limit: options?.limit ?? null,
  });
}

export function createRunDoctorChecksFrame(
  requestId: RequestId,
  includeAiGuidance = false,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "run_doctor_checks",
    include_ai_guidance: includeAiGuidance,
  });
}

export function createApplyDoctorFixFrame(
  requestId: RequestId,
  fixId: AllowlistedFixId,
  workspaceScopeId?: WorkspaceScopeId | null,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "apply_doctor_fix",
    fix_id: fixId,
    workspace_scope_id: workspaceScopeId ?? null,
  });
}

export function createListAccountProfilesFrame(
  requestId: RequestId,
  provider?: string | null,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "list_account_profiles",
    provider: provider ?? null,
  });
}

export function createUpsertAccountProfileFrame(
  requestId: RequestId,
  profile: AccountProfileInput,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "upsert_account_profile",
    profile,
  });
}

export function createDeleteAccountProfileFrame(
  requestId: RequestId,
  accountId: string,
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "delete_account_profile",
    account_id: accountId,
  });
}

export function createPreviewAccountSwitchFrame(
  requestId: RequestId,
  sessionId: SessionId,
  botId: BotId,
  targetAccountId: string,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, {
    op: "preview_account_switch",
    session_id: sessionId,
    bot_id: botId,
    target_account_id: targetAccountId,
  });
}

export function createSwitchSessionAccountFrame(
  requestId: RequestId,
  sessionId: SessionId,
  botId: BotId,
  targetAccountId: string,
  options?: {
    useShadowDraft?: boolean;
    hostApprovalReceiptId?: ApprovalReceiptId | null;
  },
): Extract<ClientFrame, { type: "command" }> {
  return createCommandFrame(requestId, {
    op: "switch_session_account",
    session_id: sessionId,
    bot_id: botId,
    target_account_id: targetAccountId,
    use_shadow_draft: options?.useShadowDraft ?? false,
    host_approval_receipt_id: options?.hostApprovalReceiptId ?? null,
  });
}

export function createGetSecretProviderStatusFrame(
  requestId: RequestId,
): Extract<ClientFrame, { type: "query" }> {
  return createQueryFrame(requestId, { op: "get_secret_provider_status" });
}
