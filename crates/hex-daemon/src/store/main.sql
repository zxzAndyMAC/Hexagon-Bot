CREATE TABLE fallback_chains(id BLOB PRIMARY KEY NOT NULL);
CREATE TABLE fallback_slots(
 id BLOB PRIMARY KEY NOT NULL, chain_id BLOB NOT NULL REFERENCES fallback_chains,
 position INTEGER NOT NULL, backend_id BLOB NOT NULL,
 UNIQUE(chain_id,position), UNIQUE(chain_id,backend_id));
CREATE TABLE bots(id BLOB PRIMARY KEY NOT NULL, chain_id BLOB NOT NULL REFERENCES fallback_chains);
CREATE TABLE sessions(
 id BLOB PRIMARY KEY NOT NULL, target_kind TEXT NOT NULL CHECK(target_kind IN ('bot','group')),
 target_id BLOB NOT NULL, workspace_scope_id TEXT);
CREATE TABLE turns(
 id BLOB PRIMARY KEY NOT NULL, session_id BLOB NOT NULL REFERENCES sessions,
 bot_id BLOB NOT NULL REFERENCES bots, attempt_epoch INTEGER NOT NULL DEFAULT 0,
 status TEXT NOT NULL DEFAULT 'running', UNIQUE(session_id,id,bot_id));
CREATE TABLE attempts(
 id BLOB PRIMARY KEY NOT NULL, turn_id BLOB NOT NULL REFERENCES turns,
 attempt_epoch INTEGER NOT NULL, backend_id BLOB NOT NULL,
 status TEXT NOT NULL DEFAULT 'running', fenced INTEGER NOT NULL DEFAULT 0,
 UNIQUE(turn_id,attempt_epoch));
CREATE TABLE canonical_events(
 id BLOB PRIMARY KEY NOT NULL, session_id BLOB NOT NULL REFERENCES sessions,
 seq INTEGER NOT NULL, attempt_id BLOB NOT NULL REFERENCES attempts, kind TEXT NOT NULL,
 body TEXT NOT NULL, UNIQUE(session_id,seq));
CREATE TRIGGER ordered BEFORE INSERT ON canonical_events
 WHEN NEW.seq <> (SELECT coalesce(max(seq),0)+1 FROM canonical_events WHERE session_id=NEW.session_id)
 BEGIN SELECT raise(ABORT,'sequence'); END;
CREATE TRIGGER immutable BEFORE UPDATE ON canonical_events BEGIN SELECT raise(ABORT,'immutable'); END;
CREATE TRIGGER retained BEFORE DELETE ON canonical_events BEGIN SELECT raise(ABORT,'immutable'); END;
CREATE TABLE groups(id BLOB PRIMARY KEY NOT NULL);
CREATE TABLE group_members(
 id BLOB PRIMARY KEY NOT NULL, group_id BLOB NOT NULL REFERENCES groups,
 bot_id BLOB NOT NULL REFERENCES bots, UNIQUE(group_id,bot_id));
CREATE TABLE handoffs(
 id BLOB PRIMARY KEY NOT NULL, attempt_id BLOB UNIQUE NOT NULL REFERENCES attempts,
 capsule TEXT NOT NULL);
CREATE UNIQUE INDEX active_slot ON turns(session_id,bot_id) WHERE status='running';
CREATE TABLE effects(
 id BLOB PRIMARY KEY NOT NULL, turn_id BLOB NOT NULL REFERENCES turns,
 attempt_id BLOB NOT NULL REFERENCES attempts, action_key BLOB NOT NULL,
 status TEXT NOT NULL, digest BLOB, UNIQUE(turn_id,action_key));
CREATE TABLE backend_bindings(
 id BLOB PRIMARY KEY NOT NULL, session_id BLOB NOT NULL REFERENCES sessions,
 bot_id BLOB NOT NULL REFERENCES bots, backend_id BLOB NOT NULL,
 native_session_id BLOB NOT NULL, synced_through_seq INTEGER NOT NULL,
 UNIQUE(session_id,bot_id,backend_id));
CREATE TABLE memories(
 id BLOB PRIMARY KEY NOT NULL, domain INTEGER NOT NULL, owner TEXT NOT NULL,
 body TEXT NOT NULL, supersedes BLOB UNIQUE REFERENCES memories,
 tombstoned_at INTEGER);
CREATE INDEX memory_owner ON memories(domain,owner);
CREATE VIRTUAL TABLE memory_fts USING fts5(body);
CREATE VIEW visible_memory AS SELECT m.rowid AS idx,m.* FROM memories m
 WHERE tombstoned_at IS NULL AND NOT EXISTS(SELECT 1 FROM memories WHERE supersedes=m.id);
