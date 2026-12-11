-- R1-SPEC v1.2 §4.4：内核竖切影子 schema。纪律（§4.1）：只新增 kernel_* 表、
-- 索引、trigger；不改 legacy 表、不 backfill、不drop。0080-0083 留 fusion，
-- 序号冲突 fail 不 remap。append-only trigger 守 commands/events/turn_messages/
-- stream_checkpoints 四面事实墙；projection 表（turns/effects/attempts/batch_items/
-- permissions/usage/recovery/runtime_modes）可更新但每次更新必须与产生它的
-- 事件同事务（writer 纪律，不由 trigger 强制）。
-- 迁移 runner 已在 unchecked_transaction 内逐文件 execute_batch；迁移文件自身不得再写 BEGIN/COMMIT。
CREATE TABLE kernel_commands (
  project_id TEXT NOT NULL REFERENCES projects(id),
  command_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  schema_version INTEGER NOT NULL,
  idempotency_key TEXT NOT NULL,
  actor_kind TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  process_incarnation TEXT NOT NULL,
  causation_event_seq INTEGER,
  correlation_id TEXT,
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json) AND json_type(payload_json)='object'),
  payload_sha256 TEXT NOT NULL,
  received_wall_ms INTEGER NOT NULL,
  receipt_status TEXT NOT NULL CHECK (receipt_status IN ('accepted','rejected')),
  receipt_error_code TEXT,
  PRIMARY KEY (project_id, command_id)
);
CREATE INDEX idx_kernel_commands_idempotency
  ON kernel_commands(project_id, kind, idempotency_key);
CREATE INDEX idx_kernel_commands_project_kind
  ON kernel_commands(project_id, kind, command_id);

CREATE TABLE kernel_events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id TEXT NOT NULL REFERENCES projects(id),
  event_id TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL,
  schema_version INTEGER NOT NULL,
  command_id TEXT NOT NULL,
  causation_event_seq INTEGER,
  correlation_id TEXT,
  turn_id TEXT,
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json) AND json_type(payload_json)='object'),
  payload_sha256 TEXT NOT NULL,
  wall_ms INTEGER NOT NULL,
  FOREIGN KEY (project_id, command_id)
    REFERENCES kernel_commands(project_id, command_id)
);
CREATE INDEX idx_kernel_events_project_kind ON kernel_events(project_id, kind, seq);
CREATE INDEX idx_kernel_events_turn ON kernel_events(project_id, turn_id, seq);

CREATE TABLE kernel_turns (
  project_id TEXT NOT NULL REFERENCES projects(id),
  turn_id TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  stage_run_id TEXT,
  activation_root_turn_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('model_effect_active','tool_batch_active','permission_wait','recovery_wait','terminal')),
  instruction TEXT NOT NULL,
  instruction_sha256 TEXT NOT NULL,
  model_slot TEXT NOT NULL,
  resolution_json TEXT NOT NULL CHECK (json_valid(resolution_json) AND json_type(resolution_json)='object'),
  resolution_sha256 TEXT NOT NULL,
  binding_resolution_id TEXT,
  initial_tools_json TEXT NOT NULL CHECK (json_valid(initial_tools_json)),
  initial_tools_sha256 TEXT NOT NULL,
  continuation_index INTEGER NOT NULL CHECK (continuation_index >= 0),
  round INTEGER NOT NULL CHECK (round >= 0), -- round within current continuation; legacy continuation resets it to 0
  next_message_seq INTEGER NOT NULL CHECK (next_message_seq >= 0),
  active_batch_id TEXT,
  terminal_outcome TEXT,
  terminal_reason TEXT,
  created_event_seq INTEGER NOT NULL,
  updated_event_seq INTEGER NOT NULL,
  created_wall_ms INTEGER NOT NULL,
  updated_wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, turn_id)
);

CREATE TABLE kernel_turn_messages (
  project_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  seq INTEGER NOT NULL CHECK (seq >= 0),
  role TEXT NOT NULL,
  content_json TEXT NOT NULL CHECK (json_valid(content_json) AND json_type(content_json)='array'),
  content_sha256 TEXT NOT NULL,
  origin_event_seq INTEGER NOT NULL,
  wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, turn_id, seq),
  FOREIGN KEY (project_id, turn_id)
    REFERENCES kernel_turns(project_id, turn_id)
);

CREATE TABLE kernel_effects (
  project_id TEXT NOT NULL REFERENCES projects(id),
  effect_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  turn_id TEXT,
  batch_id TEXT,
  batch_ordinal INTEGER,
  tool_call_id TEXT,
  state TEXT NOT NULL CHECK (state IN (
    'pending','leased','running','permission_wait','succeeded','failed',
    'retryable','outcome_unknown','abandoned','retired','cancelled','denied'
  )),
  input_json TEXT NOT NULL CHECK (json_valid(input_json) AND json_type(input_json)='object'),
  input_sha256 TEXT NOT NULL,
  resolution_json TEXT NOT NULL CHECK (json_valid(resolution_json) AND json_type(resolution_json)='object'),
  resolution_sha256 TEXT NOT NULL,
  idempotency_key TEXT NOT NULL,
  current_attempt_no INTEGER NOT NULL CHECK (current_attempt_no >= 0),
  not_before_wall_ms INTEGER,
  outcome_json TEXT CHECK (outcome_json IS NULL OR json_valid(outcome_json)),
  terminal_error_code TEXT,
  created_event_seq INTEGER NOT NULL,
  updated_event_seq INTEGER NOT NULL,
  created_wall_ms INTEGER NOT NULL,
  updated_wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, effect_id),
  UNIQUE (project_id, idempotency_key)
);
CREATE INDEX idx_kernel_effects_dispatch
  ON kernel_effects(project_id, state, not_before_wall_ms, effect_id);
CREATE INDEX idx_kernel_effects_turn
  ON kernel_effects(project_id, turn_id, batch_id, batch_ordinal);

CREATE TABLE kernel_effect_attempts (
  project_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL,
  effect_id TEXT NOT NULL,
  attempt_no INTEGER NOT NULL CHECK (attempt_no > 0),
  retry_class TEXT NOT NULL CHECK (retry_class IN ('initial','not_started_redispatch','same_resolution_retry')),
  worker_id TEXT NOT NULL,
  lease_incarnation TEXT NOT NULL,
  lease_token_sha256 TEXT NOT NULL,
  leased_wall_ms INTEGER NOT NULL,
  lease_duration_ms INTEGER NOT NULL CHECK (lease_duration_ms > 0),
  lease_expires_wall_ms INTEGER NOT NULL,
  heartbeat_seq INTEGER NOT NULL DEFAULT 0 CHECK (heartbeat_seq >= 0),
  last_heartbeat_wall_ms INTEGER,
  started_wall_ms INTEGER,
  completed_wall_ms INTEGER,
  state TEXT NOT NULL CHECK (state IN (
    'leased','started','completed','expired','superseded','rejected','abandoned'
  )),
  created_event_seq INTEGER NOT NULL,
  updated_event_seq INTEGER NOT NULL,
  PRIMARY KEY (project_id, attempt_id),
  UNIQUE (project_id, effect_id, attempt_no),
  FOREIGN KEY (project_id, effect_id)
    REFERENCES kernel_effects(project_id, effect_id)
);
CREATE INDEX idx_kernel_effect_attempts_lease
  ON kernel_effect_attempts(project_id, state, lease_expires_wall_ms);

CREATE TABLE kernel_tool_batch_items (
  project_id TEXT NOT NULL,
  batch_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
  turn_id TEXT NOT NULL,
  tool_call_id TEXT NOT NULL,
  tool_name TEXT NOT NULL,
  input_json TEXT NOT NULL CHECK (json_valid(input_json) AND json_type(input_json)='object'),
  input_sha256 TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN (
    'queued','permission_wait','running','succeeded','failed','denied','not_started','unsupported'
  )),
  effect_id TEXT,
  result_class TEXT,
  result_json TEXT CHECK (result_json IS NULL OR json_valid(result_json)),
  canonical_result_json TEXT CHECK (canonical_result_json IS NULL OR (json_valid(canonical_result_json) AND json_type(canonical_result_json)='object')),
  placeholder_reason TEXT,
  created_event_seq INTEGER NOT NULL,
  updated_event_seq INTEGER NOT NULL,
  PRIMARY KEY (project_id, batch_id, ordinal),
  UNIQUE (project_id, batch_id, tool_call_id),
  FOREIGN KEY (project_id, turn_id)
    REFERENCES kernel_turns(project_id, turn_id)
);

CREATE TABLE kernel_permissions (
  project_id TEXT NOT NULL,
  permission_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  batch_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL,
  effect_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending','approved','denied','expired','cancelled')),
  decision TEXT CHECK (decision IS NULL OR decision IN ('approve_once','deny')),
  decision_actor TEXT,
  scope TEXT,
  reason TEXT,
  request_event_seq INTEGER NOT NULL,
  decision_event_seq INTEGER,
  created_wall_ms INTEGER NOT NULL,
  decision_wall_ms INTEGER,
  PRIMARY KEY (project_id, permission_id),
  UNIQUE (project_id, turn_id, batch_id, ordinal),
  FOREIGN KEY (project_id, effect_id)
    REFERENCES kernel_effects(project_id, effect_id)
);

CREATE TABLE kernel_usage_entries (
  project_id TEXT NOT NULL,
  usage_entry_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  effect_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('reserved','settled','voided')),
  reserved_mc INTEGER,
  estimated_prompt_tokens INTEGER,
  output_limit INTEGER,
  actual_model TEXT,
  prompt_known INTEGER NOT NULL CHECK (prompt_known IN (0,1)),
  completion_known INTEGER NOT NULL CHECK (completion_known IN (0,1)),
  prompt_tokens INTEGER CHECK (prompt_tokens IS NULL OR prompt_tokens >= 0),
  completion_tokens INTEGER CHECK (completion_tokens IS NULL OR completion_tokens >= 0),
  cost_known INTEGER NOT NULL CHECK (cost_known IN (0,1)),
  cost_millicents INTEGER CHECK (cost_millicents IS NULL OR cost_millicents >= 0),
  price_basis TEXT,
  evidence_json TEXT NOT NULL CHECK (json_valid(evidence_json) AND json_type(evidence_json)='object'),
  created_event_seq INTEGER NOT NULL,
  updated_event_seq INTEGER NOT NULL,
  created_wall_ms INTEGER NOT NULL,
  updated_wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, usage_entry_id),
  UNIQUE (project_id, effect_id, attempt_id),
  FOREIGN KEY (project_id, effect_id)
    REFERENCES kernel_effects(project_id, effect_id),
  FOREIGN KEY (project_id, attempt_id)
    REFERENCES kernel_effect_attempts(project_id, attempt_id)
);

CREATE TABLE kernel_stream_checkpoints (
  project_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  effect_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL,
  checkpoint_seq INTEGER NOT NULL CHECK (checkpoint_seq >= 0),
  kind TEXT NOT NULL,
  content_json TEXT NOT NULL CHECK (json_valid(content_json)),
  content_sha256 TEXT NOT NULL,
  byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
  origin_event_seq INTEGER NOT NULL,
  wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, turn_id, effect_id, attempt_id, checkpoint_seq)
);

CREATE TABLE kernel_recovery_items (
  project_id TEXT NOT NULL,
  recovery_id TEXT NOT NULL,
  effect_id TEXT NOT NULL,
  turn_id TEXT,
  state TEXT NOT NULL CHECK (state IN ('open','resolved','superseded')),
  classification TEXT NOT NULL CHECK (classification IN ('outcome_unknown')),
  required_action TEXT NOT NULL CHECK (required_action IN ('owner_resolution_required')),
  evidence_json TEXT NOT NULL CHECK (json_valid(evidence_json) AND json_type(evidence_json)='object'),
  resolution_json TEXT CHECK (resolution_json IS NULL OR (json_valid(resolution_json) AND json_type(resolution_json)='object')),
  opened_event_seq INTEGER NOT NULL,
  resolved_event_seq INTEGER,
  opened_wall_ms INTEGER NOT NULL,
  resolved_wall_ms INTEGER,
  reopen_count INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_id, recovery_id),
  UNIQUE (project_id, effect_id),
  FOREIGN KEY (project_id, effect_id)
    REFERENCES kernel_effects(project_id, effect_id)
);

CREATE TABLE kernel_runtime_modes (
  project_id TEXT PRIMARY KEY REFERENCES projects(id),
  mode TEXT NOT NULL CHECK (mode IN ('off','shadow_fixture')),
  kernel_epoch_event_seq INTEGER,
  updated_by TEXT NOT NULL,
  updated_wall_ms INTEGER NOT NULL
);

CREATE TRIGGER kernel_commands_no_update BEFORE UPDATE ON kernel_commands
BEGIN SELECT RAISE(ABORT, 'kernel_commands append-only'); END;
CREATE TRIGGER kernel_commands_no_delete BEFORE DELETE ON kernel_commands
BEGIN SELECT RAISE(ABORT, 'kernel_commands append-only'); END;
CREATE TRIGGER kernel_events_no_update BEFORE UPDATE ON kernel_events
BEGIN SELECT RAISE(ABORT, 'kernel_events append-only'); END;
CREATE TRIGGER kernel_events_no_delete BEFORE DELETE ON kernel_events
BEGIN SELECT RAISE(ABORT, 'kernel_events append-only'); END;
CREATE TRIGGER kernel_turn_messages_no_update BEFORE UPDATE ON kernel_turn_messages
BEGIN SELECT RAISE(ABORT, 'kernel_turn_messages append-only'); END;
CREATE TRIGGER kernel_turn_messages_no_delete BEFORE DELETE ON kernel_turn_messages
BEGIN SELECT RAISE(ABORT, 'kernel_turn_messages append-only'); END;
CREATE TRIGGER kernel_stream_checkpoints_no_update BEFORE UPDATE ON kernel_stream_checkpoints
BEGIN SELECT RAISE(ABORT, 'kernel_stream_checkpoints append-only'); END;
CREATE TRIGGER kernel_stream_checkpoints_no_delete BEFORE DELETE ON kernel_stream_checkpoints
BEGIN SELECT RAISE(ABORT, 'kernel_stream_checkpoints append-only'); END;
