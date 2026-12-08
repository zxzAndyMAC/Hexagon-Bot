-- R04: old messages have no native search references. Only the public source
-- projection belongs on a message. Recovery material is private to the event.
ALTER TABLE messages ADD COLUMN sources TEXT;
CREATE TABLE native_search_replay (
    event_id INTEGER PRIMARY KEY REFERENCES events(id) ON DELETE CASCADE,
    payload TEXT NOT NULL
);

-- Existing inline 0073 recovery events predate the private table. Move only
-- affected envelopes, preserving their event IDs, scopes and exact material.
INSERT INTO native_search_replay(event_id, payload)
SELECT e.id, e.payload FROM events AS e
WHERE e.kind = 'system' AND json_valid(e.payload)
  AND json_extract(e.payload, '$.kind') IN ('activation_observation', 'model_request_checkpoint')
  AND EXISTS (
    SELECT 1 FROM json_tree(e.payload) AS j
    WHERE j.key = 'type' AND j.value = 'opaque'
  );
UPDATE events
SET payload = json_remove(payload, '$.checkpoint', '$.content')
WHERE id IN (SELECT event_id FROM native_search_replay);
