-- I05: historical money and token flags are immutable. Only an exact
-- checkpoint can identify an old attempt at read time.
ALTER TABLE usage ADD COLUMN origin_event_id INTEGER;
ALTER TABLE usage ADD COLUMN origin_root INTEGER;
ALTER TABLE usage ADD COLUMN origin_kind TEXT;
ALTER TABLE usage ADD COLUMN origin_ref TEXT;
ALTER TABLE usage ADD COLUMN observed_model TEXT;
ALTER TABLE usage ADD COLUMN error_code TEXT;
CREATE INDEX usage_origin ON usage(project_id,origin_event_id,id) WHERE record_kind='request';
CREATE INDEX usage_activation_cost ON usage(project_id,origin_root,origin_event_id) WHERE record_kind='request' AND origin_root IS NOT NULL;
CREATE INDEX checkpoint_activation ON events(project_id,root_turn_id,id) WHERE json_extract(execution_facts,'$.ledger') IS NOT NULL;
CREATE INDEX permission_question_event ON events(project_id,json_extract(execution_facts,'$.question'),id) WHERE kind='permission_asked';
CREATE INDEX usage_attempt_page ON usage(project_id,id) WHERE record_kind='request';
CREATE INDEX artist_image_intents ON events(project_id,id) WHERE json_extract(execution_facts,'$.image_request')=1;
-- Spill pointers already preserve their System kind. An old image intent is
-- evidence for a gap, never a receipt. Leave the existing index queue intact.
UPDATE events SET execution_facts=json_set(execution_facts,'$.image_request',json('true'))
 WHERE kind='system' AND execution_facts IS NOT NULL AND json_extract(payload,'$.kind')='artist_image_request';
