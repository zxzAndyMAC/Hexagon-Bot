-- H02 / ADR 0092. Event decisions survive configuration edits. Executions
-- and per-request consumers have different uniqueness boundaries (H5).
CREATE TABLE hook_skill_events (
    event_key TEXT PRIMARY KEY NOT NULL,
    envelope TEXT NOT NULL,
    matches_json TEXT NOT NULL,
    disposition TEXT NOT NULL DEFAULT 'pending',
    selected_keys TEXT NOT NULL DEFAULT '[]',
    candidate_summary TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE hook_skill_receipts (
    execution_key TEXT PRIMARY KEY NOT NULL,
    event_key TEXT NOT NULL REFERENCES hook_skill_events(event_key),
    snapshot TEXT,
    failure_code TEXT,
    CHECK ((snapshot IS NULL) != (failure_code IS NULL))
);
CREATE TABLE hook_skill_deliveries (
    execution_key TEXT NOT NULL REFERENCES hook_skill_receipts(execution_key),
    request_id INTEGER NOT NULL REFERENCES events(id),
    PRIMARY KEY(execution_key, request_id)
);
