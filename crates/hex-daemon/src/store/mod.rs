use hex_telemetry::QuotaSnapshot;

#[must_use]
pub fn is_authoritative(snapshot: &QuotaSnapshot) -> bool {
    snapshot.authoritative
}
pub(crate) mod actor;
pub mod maintenance;
/// Wave 3.3B daemon runtime primitives (outbox, teardown tree, speculative compaction,
/// group FYI coalescer, and SQLite composer drafts / orphan GC).
pub mod runtime {
    pub use crate::transport::wire::context::speculative;
    pub use crate::transport::wire::drafts;
    pub use crate::transport::wire::turns::{outbox, teardown};
    pub use crate::transport::wire::w3_bots::coalesce;
}
use crate::ids::*;
use crate::{Error, Result};
use actor::Actor;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

#[derive(Clone)]
pub struct Store {
    pub(crate) p2: std::sync::Arc<crate::transport::wire::p2::State>,
    pub(crate) root: std::path::PathBuf,
    pub(crate) db: Actor,
    pub(crate) mcp: std::sync::Arc<crate::mcp::Hub>,
    pub(crate) scm: std::sync::Arc<crate::scm::Registry>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fence {
    pub session: SessionId,
    pub turn: TurnId,
    pub bot: BotId,
    pub epoch: i64,
    pub attempt: AttemptId,
    pub backend: BackendId,
}
pub enum Target {
    Direct(BotId),
    Group(GroupId),
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub id: Uuid,
    pub seq: i64,
    pub attempt: AttemptId,
    pub kind: String,
    pub body: String,
}

fn current(db: &Connection, s: SessionId, t: TurnId, b: BotId) -> Result<Fence> {
    db.query_row(
        "SELECT a.id,a.attempt_epoch,a.backend_id FROM turns t JOIN attempts a ON
                 t.id=a.turn_id AND t.attempt_epoch=a.attempt_epoch WHERE t.session_id=? AND
                 t.id=? AND t.bot_id=? AND t.status='running' AND a.fenced=0 AND
                 a.status IN ('running','sync_pending')",
        params![s, t, b],
        |r| {
            Ok(Fence {
                session: s,
                turn: t,
                bot: b,
                attempt: r.get(0)?,
                epoch: r.get(1)?,
                backend: r.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or(Error::Stale)
}
pub(crate) fn check(db: &Connection, f: Fence) -> Result<()> {
    check_identity(db, f)?;
    if !db.query_row(
        "SELECT status='running' FROM attempts WHERE id=?",
        [f.attempt],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::Denied);
    }
    Ok(())
}
fn check_identity(db: &Connection, f: Fence) -> Result<()> {
    if current(db, f.session, f.turn, f.bot)? != f {
        return Err(Error::Stale);
    }
    Ok(())
}
pub(crate) fn emit(db: &Connection, f: Fence, kind: &str, body: &str) -> Result<i64> {
    Ok(db.query_row(
        "INSERT INTO canonical_events SELECT ?,?,coalesce(max(seq),0)+1,?,?,? FROM
                 canonical_events WHERE session_id=? RETURNING seq",
        params![Uuid::now_v7(), f.session, f.attempt, kind, body, f.session],
        |r| r.get(0),
    )?)
}
impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        crate::upgrade::open(root, &crate::upgrade::System)
    }
    pub fn actor(&self) -> &actor::Actor {
        &self.db
    }
    pub(crate) fn start(
        root: &Path,
        db_root: &Path,
        lease: std::sync::Arc<crate::upgrade::Lease>,
    ) -> Result<Self> {
        let store = Self {
            p2: Default::default(),
            mcp: Default::default(),
            scm: Default::default(),
            root: root.to_path_buf(),
            db: Actor::open(
                &db_root.join("main.sqlite"),
                *b"HXDB",
                Some(lease),
                include_str!("main.sql"),
            )?,
        };
        store.db.write(|db| {
            crate::scm::init(db)?;
            crate::mcp::init(db)?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS cleanup_barriers(
                id BLOB PRIMARY KEY NOT NULL,session_id BLOB NOT NULL,bot_id BLOB NOT NULL,
                pgid INTEGER NOT NULL, UNIQUE(session_id,bot_id))",
            )?;
            Ok(())
        })?;
        Ok(store)
    }
    pub fn bot(&self, backends: &[BackendId]) -> Result<BotId> {
        if backends.is_empty() {
            return Err(Error::Invalid);
        }
        let slots = backends.to_vec();
        self.db.write(move |db| {
            let (bot, chain) = (BotId::fresh(), Uuid::now_v7());
            db.execute("INSERT INTO fallback_chains VALUES(?)", [chain])?;
            for (i, backend) in slots.into_iter().enumerate() {
                db.execute(
                    "INSERT INTO fallback_slots VALUES(?,?,?,?)",
                    params![Uuid::now_v7(), chain, i as i64, backend],
                )?;
            }
            db.execute("INSERT INTO bots VALUES(?,?)", params![bot, chain])?;
            Ok(bot)
        })
    }
    pub fn session(
        &self,
        target: Target,
        scope: Option<crate::memory::WorkspaceScope>,
    ) -> Result<SessionId> {
        self.db.write(move |db| {
            let (kind, bot, table) = match target {
                Target::Direct(id) => ("bot", Uuid::from(id), "bots"),
                Target::Group(id) => ("group", Uuid::from(id), "groups"),
            };
            let id = SessionId::fresh();
            if db.execute(
                &format!("INSERT INTO sessions SELECT ?,?,id,? FROM {table} WHERE id=?"),
                params![id, kind, scope.and_then(|s| s.id()), bot],
            )? != 1
            {
                return Err(Error::Invalid);
            }
            Ok(id)
        })
    }
    pub fn begin(&self, session: SessionId, bot: BotId) -> Result<Fence> {
        let _admission = self.scm.admission.try_read().map_err(|_| Error::Denied)?;
        self.db.write(move |db| {
            let backend = db.query_row(
                "SELECT backend_id FROM fallback_slots JOIN bots b ON
                 b.chain_id=fallback_slots.chain_id JOIN sessions s ON ((s.target_kind='bot'
                 AND s.target_id=b.id) OR (s.target_kind='group' AND EXISTS(SELECT 1 FROM
                 group_members WHERE group_id=s.target_id AND bot_id=b.id))) WHERE s.id=?
                 AND b.id=? AND position=0",
                params![session, bot],
                |r| r.get(0),
            )?;
            let f = Fence {
                session,
                turn: TurnId::fresh(),
                bot,
                epoch: 0,
                attempt: AttemptId::fresh(),
                backend,
            };
            db.execute(
                "INSERT INTO turns(id,session_id,bot_id) VALUES(?,?,?)",
                params![f.turn, session, bot],
            )?;
            db.execute(
                "INSERT INTO attempts(id,turn_id,attempt_epoch,backend_id) VALUES(?,?,0,?)",
                params![f.attempt, f.turn, backend],
            )?;
            clear(db, f)?;
            emit(db, f, "start", "")?;
            Ok(f)
        })
    }
    pub fn append(&self, f: Fence, body: &str) -> Result<i64> {
        self.append_once(f, ActionId::fresh(), body)
    }
    pub fn current(&self, s: SessionId, t: TurnId, b: BotId) -> Result<Fence> {
        self.db.call(move |db| current(db, s, t, b))
    }
    pub fn since(&self, s: SessionId, seq: i64) -> Result<Vec<Event>> {
        self.db.call(move |db| {
            let mut q = db.prepare(
                "SELECT id,seq,attempt_id,kind,body FROM canonical_events WHERE session_id=?
                 AND seq>? ORDER BY seq LIMIT 256",
            )?;
            Ok(q.query_map(params![s, seq], |r| {
                Ok(Event {
                    id: r.get(0)?,
                    seq: r.get(1)?,
                    attempt: r.get(2)?,
                    kind: r.get(3)?,
                    body: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
        })
    }
}

mod switch;
pub use switch::{HandoffCapsule, Resume, Switch};
impl Store {
    pub fn group(&self, members: &[BotId]) -> Result<GroupId> {
        if members.is_empty() {
            return Err(Error::Invalid);
        }
        let members = members.to_vec();
        self.db.write(move |db| {
            let id = GroupId::fresh();
            db.execute("INSERT INTO groups VALUES(?)", [id])?;
            for bot in members {
                db.execute(
                    "INSERT INTO group_members VALUES(?,?,?)",
                    params![Uuid::now_v7(), id, bot],
                )?;
            }
            Ok(id)
        })
    }
}

// Once an external write could have escaped, even process death is not
// evidence of failure. Only a matching receipt releases this bot's barrier.
fn clear(db: &Connection, f: Fence) -> Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM effects e JOIN turns t ON t.id=e.turn_id WHERE
                 t.session_id=? AND t.bot_id=? AND e.status='OutcomeUnknown')",
        params![f.session, f.bot],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::OutcomeUnknown);
    }
    Ok(())
}
impl Store {
    pub fn intent(&self, f: Fence, key: ActionId) -> Result<()> {
        self.db.write(move |db| {
            check(db, f)?;
            clear(db, f)?;
            if db.execute(
                "INSERT INTO effects VALUES(?,?,?,?,'OutcomeUnknown',NULL) ON
                 CONFLICT(turn_id,action_key) DO NOTHING",
                params![Uuid::now_v7(), f.turn, f.attempt, key],
            )? != 1
            {
                return Err(Error::Denied);
            }
            crate::upgrade::enqueue(db, f, key, "external", "")
        })
    }
    pub fn receipt(&self, f: Fence, key: ActionId, digest: [u8; 32]) -> Result<()> {
        self.db.write(move |db| {
            if db.execute(
                "UPDATE effects SET status='Committed',digest=?1 WHERE turn_id=?2 AND
                 attempt_id=?3 AND action_key=?4 AND
                 ((status='OutcomeUnknown' AND digest IS NULL) OR
                  (status='Committed' AND digest=?1)) AND
                 EXISTS(SELECT 1 FROM turns t JOIN attempts a ON a.turn_id=t.id WHERE
                 t.id=?2 AND a.id=?3 AND t.session_id=?5 AND t.bot_id=?6 AND
                 a.attempt_epoch=?7 AND a.backend_id=?8)",
                params![
                    digest, f.turn, f.attempt, key, f.session, f.bot, f.epoch, f.backend
                ],
            )? != 1
            {
                return Err(Error::Denied);
            }
            db.execute("UPDATE resume_checkpoints SET state='completed',receipt=? WHERE action=? AND attempt=? AND operation='external' AND state NOT IN ('completed','cancelled')",params![digest,key,f.attempt])?;
            Ok(())
        })
    }
    pub fn cancel(&self, f: Fence) -> Result<()> {
        self.cancel_attempt(f, false)
    }

    pub(crate) fn retry_cancellation(&self, f: Fence) -> Result<()> {
        self.cancel_attempt(f, true)
    }

    fn cancel_attempt(&self, f: Fence, retry: bool) -> Result<()> {
        self.db.write(move |db| {
            // Another connection may have cancelled this exact generation.
            // A switch, exhaustion or a later generation's cancel is not proof.
            if retry
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns t JOIN attempts a ON a.turn_id=t.id
                 WHERE t.session_id=? AND t.id=? AND t.bot_id=? AND t.attempt_epoch=?
                 AND a.attempt_epoch=t.attempt_epoch AND a.id=? AND a.backend_id=?
                 AND t.status='cancelled' AND a.status='cancelled' AND a.fenced=1)",
                    params![f.session, f.turn, f.bot, f.epoch, f.attempt, f.backend],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(());
            }
            check_identity(db, f)?;
            fence_cancelled(db, f)
        })
    }
}

impl Store {
    pub fn check_workspace(&self, f: Fence, scope: crate::memory::WorkspaceScope) -> Result<()> {
        self.db.call(move |db| {
            check_identity(db, f)?;
            let id = scope.id().ok_or(Error::Denied)?;
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND workspace_scope_id=?)",
                params![f.session, id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Denied);
            }
            Ok(())
        })
    }
}

pub(crate) fn fence_cancelled(db: &Connection, f: Fence) -> Result<()> {
    db.execute("UPDATE turns SET status='cancelled' WHERE id=?", [f.turn])?;
    db.execute(
        "UPDATE attempts SET status='cancelled',fenced=1 WHERE id=?",
        [f.attempt],
    )?;
    db.execute("UPDATE resume_checkpoints SET state='cancelled' WHERE attempt=? AND state='queued' AND operation!='external'",[f.attempt])?;
    emit(db, f, "cancel", "")?;
    Ok(())
}

// Run on the same writer transaction as deletion of the directory grants.
// Do not synthesize a success receipt for any outstanding external effect.
pub(crate) fn revoke_native(db: &Connection, scope: &str) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT t.session_id,t.id,t.bot_id FROM turns t
        JOIN workspace_native n ON n.session=t.session_id
        JOIN workspace_bindings b USING(generation)
        WHERE b.scope=? AND t.status='running'",
    )?;
    let live = stmt
        .query_map([scope], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (session, turn, bot) in live {
        // Revocation invalidates authority. It is not a user cancellation
        // receipt for a previously accepted command.
        db.execute(
            "UPDATE resume_checkpoints SET state='review' WHERE turn=? AND state='queued'",
            [turn],
        )?;
        fence_cancelled(db, current(db, session, turn, bot)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod crash {
    use super::*;
    use std::process::Command;
    const FIXTURE: &str = "HX_PRIVATE_CRASH_FIXTURE";

    #[test]
    fn before_commit_process_death_restores_whole_old_generation()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        if let Some(path) = std::env::var_os(FIXTURE) {
            let root = Path::new(&path);
            let old: Fence = serde_json::from_slice(&std::fs::read(root.join("fence"))?)?;
            let store = Store::open(root)?;
            // Fault injection at the SQLite boundary, after every staged write.
            store.db.call(|db| {
                db.commit_hook(Some(|| -> bool { std::process::exit(77) }))?;
                Ok(())
            })?;
            store.switch(old, Switch::RateLimited)?;
            return Err("commit unexpectedly returned".into());
        }
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path())?;
        let bot = db.bot(&[BackendId::fresh(), BackendId::fresh()])?;
        let session = db.session(Target::Direct(bot), None)?;
        let f = db.begin(session, bot)?;
        std::fs::write(dir.path().join("fence"), serde_json::to_vec(&f)?)?;
        drop(db);
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "store::crash::before_commit_process_death_restores_whole_old_generation",
            ])
            .env(FIXTURE, dir.path())
            .stdout(std::process::Stdio::null())
            .status()?;
        assert_eq!(status.code(), Some(77));
        let db = Store::open(dir.path())?;
        assert_eq!(db.current(session, f.turn, bot)?, f);
        assert_eq!(db.since(session, 0)?.len(), 1);
        let next = db.switch(f, Switch::RateLimited)?;
        assert_eq!(next.epoch, 1);
        assert_eq!(db.handoff(next.attempt)?.identity_header, f);
        Ok(())
    }
}
