-- I08: historical bookings have no millisecond dispatch evidence.
ALTER TABLE usage ADD COLUMN timing_key TEXT;
ALTER TABLE usage ADD COLUMN request_timing TEXT;

-- The interval belongs to the logical retry loop. Its predecessor is a
-- witness, never a charge or part of that attempt's measured duration.
CREATE TABLE request_waits (
  project_id TEXT NOT NULL,
  after_request TEXT NOT NULL,
  next_candidate TEXT,
  live_key TEXT,
  kind TEXT NOT NULL,
  started_ms INTEGER NOT NULL,
  ended_ms INTEGER,
  elapsed_ms INTEGER,
  reason TEXT,
  PRIMARY KEY(project_id, after_request)
);

CREATE INDEX usage_activation_attempt_page ON usage(project_id,origin_root,id) WHERE record_kind='request' AND origin_root IS NOT NULL;

-- This contains only unbooked image dispatches. Successful settlement moves
-- the timing to the original usage row in one transaction.
CREATE TABLE image_dispatches (
  project_id TEXT NOT NULL,
  event INTEGER NOT NULL,
  request_id TEXT NOT NULL,
  proposal TEXT NOT NULL,
  model TEXT NOT NULL,
  timing_key TEXT,
  request_timing TEXT,
  PRIMARY KEY(project_id,event),
  UNIQUE(project_id,request_id)
);
