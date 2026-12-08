-- R05 / ADR 0097. Only the native loader can bind an audit to an action.
-- Keep unbounded candidate/source identifiers in SQLite, so a large load's
-- identity never depends on a mutable spill file. Old actions stay unknown.
CREATE TABLE experience_load_receipts (
    action_id TEXT PRIMARY KEY REFERENCES tool_actions(id) ON DELETE CASCADE,
    event_id INTEGER NOT NULL UNIQUE REFERENCES events(id) ON DELETE CASCADE,
    result_digest TEXT NOT NULL,
    candidates_json TEXT NOT NULL
);
CREATE INDEX experience_load_call ON tool_actions(project_id,agent_id,tool_call_id)
    WHERE tool='load_skill';
CREATE INDEX experience_load_deliveries ON events(project_id,json_extract(payload,'$.materialization_id'),id)
    WHERE kind='system' AND json_extract(payload,'$.kind')='experience_load_observed'
    AND json_extract(payload,'$.phase')='delivered';
