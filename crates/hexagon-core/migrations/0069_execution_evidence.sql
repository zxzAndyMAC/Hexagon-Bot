-- I04 pages seek only inside one activation. Re-project affected historical
-- rows through the existing bounded maintenance queue, preserving payloads.
CREATE INDEX execution_page ON events(project_id,root_turn_id,id);
CREATE INDEX execution_action_events ON events(project_id,root_turn_id,action_id,kind,id);
CREATE INDEX execution_action_source ON events(project_id,action_id,kind,id) WHERE action_id IS NOT NULL;
DROP INDEX execution_pending;
CREATE INDEX execution_pending ON events(project_id,id)
 WHERE execution_facts IS NULL AND kind IN ('turn_started','turn_finished','turn_failed','system','tool_called','tool_result','permission_asked','permission_allowed','permission_denied');
UPDATE events SET execution_facts=NULL
 WHERE kind IN ('permission_asked','permission_allowed','permission_denied','tool_called','tool_result')
 OR (kind='system' AND json_extract(payload,'$.kind') IN ('tool_execution_started','model_request_failed','model_request_retrying','model_request_recovered','model_request_superseded'))
 OR (kind='turn_started' AND json_extract(execution_facts,'$.role')='resume');
