-- I03: these columns are rebuildable metadata on the original event.
ALTER TABLE events ADD COLUMN root_turn_id INTEGER;
ALTER TABLE events ADD COLUMN turn_id INTEGER;
ALTER TABLE events ADD COLUMN request_event_id INTEGER;
ALTER TABLE events ADD COLUMN action_id TEXT;
ALTER TABLE events ADD COLUMN execution_facts TEXT;
CREATE INDEX execution_roots ON events(project_id,id)
 WHERE kind='turn_started' AND root_turn_id=id;
CREATE INDEX execution_members ON events(project_id,root_turn_id,kind,id)
 WHERE root_turn_id IS NOT NULL;
CREATE INDEX execution_turn ON events(project_id,turn_id,kind,id)
 WHERE turn_id IS NOT NULL;
CREATE INDEX execution_pending ON events(project_id,id)
 WHERE execution_facts IS NULL AND kind IN ('turn_started','turn_finished','turn_failed','system','tool_called','tool_result');
CREATE INDEX execution_boundaries ON events(project_id,stage_run_id,agent_id,id DESC)
 WHERE stage_run_id IS NOT NULL AND kind IN ('turn_started','turn_finished','turn_failed');
CREATE INDEX execution_missing ON events(project_id,id)
 WHERE json_extract(execution_facts,'$.missing_payload')=1;
CREATE INDEX execution_ledger ON events(project_id,json_extract(execution_facts,'$.ledger'),id)
 WHERE json_extract(execution_facts,'$.ledger') IS NOT NULL;
CREATE INDEX execution_action_request ON tool_actions(project_id,request_id);
-- SQLite allocates the fresh rowid inside INSERT. Publish self-references in
-- the same statement, including when the caller owns an outer transaction.
CREATE TRIGGER execution_self AFTER INSERT ON events
WHEN NEW.execution_facts IS NOT NULL AND
 (NEW.kind='turn_started' OR json_extract(NEW.execution_facts,'$.envelope')=1)
BEGIN
 UPDATE events SET
 root_turn_id=CASE WHEN NEW.kind='turn_started' THEN coalesce(root_turn_id,NEW.id) ELSE root_turn_id END,
 turn_id=CASE WHEN NEW.kind='turn_started' THEN NEW.id ELSE turn_id END,
 request_event_id=CASE WHEN NEW.kind='system' THEN NEW.id ELSE request_event_id END
 WHERE id=NEW.id;
END;
