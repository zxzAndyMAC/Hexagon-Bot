export type * from "./bindings";

import type {
  AttachmentToken,
  BotId,
  ClientFrame,
  CommandId,
  CommandRequest,
  ContextUsage,
  GroupId,
  GroupTaskId,
  QueryRequest,
  ReplyTarget,
  RequestId,
  SafeU64,
  ServerFrame,
  SessionId,
  StreamDeliveryMode,
  StreamTopic,
  SubscriptionId,
  TextHighlightRange,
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
    } else if (
      frame.command.op === "update_app_settings" &&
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
