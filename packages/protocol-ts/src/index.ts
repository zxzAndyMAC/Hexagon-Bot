export type * from "./bindings";

import type {
  AttachmentToken,
  AuditLogFilter,
  BackendId,
  BotId,
  ClientFrame,
  CommandId,
  CommandRequest,
  ConfigImportMode,
  ContextUsage,
  DiffAnnotationRef,
  GroupId,
  GroupTaskId,
  QueryRequest,
  ReplyTarget,
  RequestId,
  SafeU64,
  ServerFrame,
  SessionId,
  Sha256Hex,
  StorageCleanupTarget,
  StreamDeliveryMode,
  StreamTopic,
  SttEngineId,
  SubscriptionId,
  TextHighlightRange,
  TurnId,
  UiResumeState,
  VoiceSettings,
  WorkspaceScopeId,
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
export const MAX_SESSION_DRAFT_TEXT_BYTES = 32_768 as const;
export const MAX_SESSION_DRAFT_STASHED_BYTES = 32_768 as const;
/** Combined `text + stashed_text` budget (`48 KiB`), keeping full draft frames `< 64 KiB`. */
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
  },
): Extract<ClientFrame, { type: "command" }> {
  const tokens = options?.attachmentTokens ?? [];
  const retained = options?.retainedAttachmentIds ?? [];
  const stashed = options?.stashedText ?? null;
  return createCommandFrame(requestId, {
    op: "save_session_draft",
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
    }
  }
  if (frame.type === "command") {
    if (frame.command.op === "send_message") {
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
      if (textBytes + stashedBytes > MAX_SESSION_DRAFT_COMBINED_BYTES) {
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
    }
  }
  return JSON.stringify(frame);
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
