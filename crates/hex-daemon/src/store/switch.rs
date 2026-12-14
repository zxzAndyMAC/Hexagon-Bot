use super::*;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Switch {
    Manual(BackendId),
    QuotaExhausted,
    RateLimited,
    AuthExpired,
    BackendUnavailable,
    ContextOverflow,
    UserCancelled,
    PermissionDeniedByUser,
    UnknownSideEffectInFlight,
    PolicyHardRefusal,
}

#[derive(Serialize, Deserialize)]
pub struct HandoffCapsule {
    pub completed_tool_receipts: Vec<(ActionId, [u8; 32])>,
    pub identity_header: Fence,
    pub digest_through_seq: i64,
    pub timeline_digest: String,
    pub workspace_snapshot: Option<String>,
    pub superseded_partial_policy: String,
}

fn capsule(db: &Connection, attempt: AttemptId) -> Result<HandoffCapsule> {
    let data: String = db.query_row(
        "SELECT capsule FROM handoffs WHERE attempt_id=?",
        [attempt],
        |r| r.get(0),
    )?;
    serde_json::from_str(&data).map_err(|_| Error::Invalid)
}
impl Store {
    pub fn handoff(&self, attempt: AttemptId) -> Result<HandoffCapsule> {
        self.db.call(move |db| capsule(db, attempt))
    }
    /// Returning the next fence is the dispatch boundary. No callback can
    /// observe the proposed generation while SQLite still holds the write lock.
    pub fn switch(&self, old: Fence, why: Switch) -> Result<Fence> {
        self.transition(old, why, None)
    }
    pub(crate) fn transition(
        &self,
        old: Fence,
        why: Switch,
        managed: Option<i32>,
    ) -> Result<Fence> {
        self.db
            .write(move |db| {
                check(db, old)?;
                clear(db, old)?;
                let manual = match why {
                    Switch::Manual(id) if id != old.backend => Some(id),
                    Switch::QuotaExhausted
                    | Switch::RateLimited
                    | Switch::AuthExpired
                    | Switch::BackendUnavailable
                    | Switch::ContextOverflow => None,
                    _ => return Err(Error::Denied),
                };
                let Some(backend) = db
                    .query_row(
                        "SELECT s.backend_id FROM fallback_slots s JOIN bots b ON
                 s.chain_id=b.chain_id WHERE b.id=?1 AND (s.backend_id=?2 OR (?2 IS NULL AND
                 NOT EXISTS( SELECT 1 FROM attempts WHERE turn_id=?3 AND
                 backend_id=s.backend_id) AND ?4+1<(SELECT count(*) FROM fallback_slots
                 WHERE chain_id=b.chain_id))) ORDER BY s.position LIMIT 1",
                        params![old.bot, manual, old.turn, old.epoch],
                        |r| r.get(0),
                    )
                    .optional()?
                else {
                    if manual.is_some() {
                        return Err(Error::Denied);
                    }
                    db.execute("UPDATE turns SET status='exhausted' WHERE id=?", [old.turn])?;
                    db.execute(
                        "UPDATE attempts SET status='exhausted',fenced=1 WHERE id=?",
                        [old.attempt],
                    )?;
                    emit(db, old, "exhausted", "")?;
                    return Ok(None);
                };
                let next = Fence {
                    backend,
                    attempt: AttemptId::fresh(),
                    epoch: old.epoch.checked_add(1).ok_or(Error::Invalid)?,
                    ..old
                };
                if db.execute(
                    "UPDATE turns SET attempt_epoch=attempt_epoch+1 WHERE session_id=? AND id=?
                 AND bot_id=? AND attempt_epoch=? AND status='running'",
                    params![old.session, old.turn, old.bot, old.epoch],
                )? != 1
                {
                    return Err(Error::Stale);
                }
                db.execute(
                    "UPDATE attempts SET status='fenced',fenced=1 WHERE id=?",
                    [old.attempt],
                )?;
                // Summarize structure only. Driver text and grants never enter a capsule.
                let (seq, count, scope): (i64, i64, Option<String>) = db.query_row(
                    "SELECT max(e.seq),count(*) FILTER(WHERE
                 e.kind='message' AND t.bot_id=?),s.workspace_scope_id FROM canonical_events e
                 JOIN sessions s ON s.id=e.session_id JOIN attempts a ON a.id=e.attempt_id
                 JOIN turns t ON t.id=a.turn_id WHERE s.id=?",
                    params![old.bot, old.session],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                let completed_tool_receipts = db
                    .prepare(
                        "SELECT action_key,digest FROM effects WHERE turn_id=? ORDER BY rowid",
                    )?
                    .query_map([old.turn], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                let capsule = HandoffCapsule {
                    completed_tool_receipts,
                    identity_header: old,
                    digest_through_seq: seq,
                    timeline_digest: format!("{count} messages through {seq}"),
                    workspace_snapshot: scope,
                    superseded_partial_policy: "exclude".into(),
                };
                let frozen = serde_json::to_string(&capsule).map_err(|_| Error::Invalid)?;
                db.execute(
                    "INSERT INTO attempts(id,turn_id,attempt_epoch,backend_id) VALUES(?,?,?,?)",
                    params![next.attempt, next.turn, next.epoch, next.backend],
                )?;
                db.execute(
                    "INSERT INTO handoffs VALUES(?,?,?)",
                    params![Uuid::now_v7(), next.attempt, frozen],
                )?;
                if let Some(group) = managed {
                    db.execute(
                        "INSERT INTO cleanup_barriers VALUES(?,?,?,?)",
                        params![Uuid::now_v7(), old.session, old.bot, group],
                    )?;
                    db.execute(
                        "UPDATE attempts SET status='sync_pending' WHERE id=?",
                        [next.attempt],
                    )?;
                }
                emit(db, next, "switch", "")?;
                Ok(Some(next))
            })?
            .ok_or(Error::Exhausted)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Resume {
    pub through: i64,
    /// None requires rebuilding from the capsule and canonical suffix.
    pub native: Option<Uuid>,
    pub replay_after: i64,
    pub rebuild: Option<Box<HandoffCapsule>>,
}
fn head(db: &Connection, f: Fence) -> Result<i64> {
    check_identity(db, f)?;
    clear(db, f)?;
    Ok(db.query_row(
        "SELECT max(e.seq) FROM canonical_events e JOIN attempts a ON a.id=e.attempt_id
         JOIN turns t ON t.id=a.turn_id WHERE e.session_id=? AND t.bot_id=?",
        params![f.session, f.bot],
        |r| r.get(0),
    )?)
}
impl Store {
    pub fn synced(&self, f: Fence, native: Uuid, through: i64) -> Result<()> {
        self.complete_import(f, Some(native), through)
    }
    pub(crate) fn complete_import(
        &self,
        f: Fence,
        native: Option<Uuid>,
        through: i64,
    ) -> Result<()> {
        self.db.write(move |db| {
            if through != head(db, f)? {
                return Err(Error::Stale);
            }
            if let Some(native) = native {
                db.execute(
                    "INSERT INTO backend_bindings VALUES(?,?,?,?,?,?) ON
                 CONFLICT(session_id,bot_id,backend_id) DO UPDATE SET
                 native_session_id=excluded.native_session_id,
                 synced_through_seq=excluded.synced_through_seq",
                    params![Uuid::now_v7(), f.session, f.bot, f.backend, native, through],
                )?;
            }
            db.execute(
                "UPDATE attempts SET status='running' WHERE id=? AND status='sync_pending'",
                [f.attempt],
            )?;
            Ok(())
        })
    }
    pub fn resume(&self, f: Fence) -> Result<Resume> {
        self.db.call(move |db| {
            let through = head(db, f)?;
            let binding: Option<(Uuid, i64)> = db
                .query_row(
                    "SELECT native_session_id,synced_through_seq FROM backend_bindings
                 WHERE session_id=? AND bot_id=? AND backend_id=?",
                    params![f.session, f.bot, f.backend],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let replay_after = binding.map_or(0, |(_, seq)| seq);
            if replay_after > through {
                return Err(Error::Invalid);
            }
            let native = binding.filter(|(_, seq)| *seq == through).map(|(id, _)| id);
            let rebuild = if native.is_none() && f.epoch > 0 {
                Some(Box::new(capsule(db, f.attempt)?))
            } else {
                None
            };
            Ok(Resume {
                through,
                native,
                replay_after,
                rebuild,
            })
        })
    }
}

impl Store {
    pub(crate) fn cleanup_barrier(&self, f: Fence) -> Result<Option<i32>> {
        self.db.call(move |db| {
            check_identity(db, f)?;
            Ok(db
                .query_row(
                    "SELECT pgid FROM cleanup_barriers WHERE session_id=? AND bot_id=?",
                    params![f.session, f.bot],
                    |r| r.get(0),
                )
                .optional()?)
        })
    }
    pub(crate) fn confirmed(&self, f: Fence, group: i32) -> Result<()> {
        self.db.write(move |db| {
            check_identity(db, f)?;
            if db.execute(
                "DELETE FROM cleanup_barriers WHERE session_id=? AND bot_id=? AND pgid=?",
                params![f.session, f.bot, group],
            )? != 1
            {
                return Err(Error::Stale);
            }
            Ok(())
        })
    }
    /// A new OS process has no prefix, even when an earlier process had
    /// acknowledged this exact head. Fence writes before attempting import.
    pub(crate) fn prepare_import(&self, f: Fence) -> Result<Resume> {
        self.db.write(move |db| {
            let through = head(db, f)?;
            let mut rebuild = if f.epoch > 0 {Some(Box::new(capsule(db, f.attempt)?))} else {None};
            let receipts:Vec<(ActionId,[u8;32])> = db.prepare(
                "SELECT action_key,digest FROM effects WHERE turn_id=? AND status='Committed' ORDER BY rowid"
            )?.query_map([f.turn], |r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            // Effects can complete after the switch without a new message.
            // Update only the import copy, keeping the original capsule frozen.
            if !receipts.is_empty() {
                if rebuild.is_none() {
                    let scope=db.query_row("SELECT workspace_scope_id FROM sessions WHERE id=?", [f.session], |r|r.get(0))?;
                    rebuild=Some(Box::new(HandoffCapsule{
                        completed_tool_receipts:vec![], identity_header:f,digest_through_seq:through,
                        timeline_digest:format!("reconnect through {through}"), workspace_snapshot:scope,
                        superseded_partial_policy:"exclude".into()
                    }));
                }
                rebuild.as_mut().ok_or(Error::Invalid)?.completed_tool_receipts=receipts;
            }
            db.execute("UPDATE attempts SET status='sync_pending' WHERE id=?",[f.attempt])?;
            db.execute("DELETE FROM backend_bindings WHERE session_id=? AND bot_id=? AND backend_id=?",params![f.session,f.bot,f.backend])?;
            Ok(Resume{through,native:None,replay_after:0,rebuild})
        })
    }

    /// Snapshot only the selected bot's committed messages. Other slots
    /// share the session cursor but their output is not a replay source.
    pub(crate) fn history(&self, f: Fence, through: i64) -> Result<Vec<(i64, String)>> {
        self.db.call(move |db| {
            if head(db, f)? != through {
                return Err(Error::Stale);
            }
            let mut q = db.prepare(
                "SELECT e.seq,e.body FROM canonical_events e
                 JOIN attempts a ON e.attempt_id=a.id
                 JOIN turns t ON t.id=a.turn_id
                 WHERE e.session_id=? AND t.bot_id=? AND e.seq<=?
                 AND e.kind='message' ORDER BY e.seq LIMIT 257",
            )?;
            let mut rows = q.query(params![f.session, f.bot, through])?;
            let mut history = Vec::new();
            let mut remaining = 60_000usize;
            while let Some(row) = rows.next()? {
                let text: String = row.get(1)?;
                remaining = remaining.checked_sub(text.len()).ok_or(Error::Invalid)?;
                if history.len() == 256 {
                    return Err(Error::Invalid);
                }
                history.push((row.get(0)?, text));
            }
            Ok(history)
        })
    }
}
