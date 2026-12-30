//! Read the native checkpoint ledger. Wire chat session identifiers do
//! not confer authority over native attempts.
use super::*;
use crate::store::Fence;
use RecoveryCheckpointStatus as State;
use RecoveryDispositionKind as Disposition;
use RecoveryHumanReviewReason as Reason;
use uuid::Uuid;
// Native calls now have per-attempt action keys. Match the durable live start
// even after closure, since migrated offline effects can also share a command ID.
const ROWS: &str =
    "SELECT c.command,c.action,t.session_id,c.turn,t.bot_id,c.attempt,a.attempt_epoch,a.backend_id,
 c.scope,c.generation,c.operation,c.attempts,c.state,
 EXISTS(SELECT 1 FROM effects e WHERE e.turn_id=c.turn AND e.action_key=c.action
 AND e.attempt_id=c.attempt AND e.status='OutcomeUnknown' AND e.digest IS NULL),
 EXISTS(SELECT 1 FROM resume_checkpoints start JOIN outbox_effects o ON o.command=start.command
 WHERE start.turn=c.turn AND o.kind='live_start')
 AND EXISTS(SELECT 1 FROM effects e WHERE e.id=c.command AND e.action_key=c.action
 AND e.turn_id=c.turn AND e.attempt_id=c.attempt),
 t.status='live' AND a.status='live' AND t.attempt_epoch=a.attempt_epoch AND a.fenced=0
 FROM resume_checkpoints c JOIN turns t ON c.turn=t.id
 JOIN attempts a ON a.id=c.attempt AND a.turn_id=t.id
 AND NOT EXISTS(SELECT 1 FROM outbox_effects o WHERE o.command=c.command
 AND o.kind IN ('live_start','live_cancel','live_switch'))";
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
struct Row {
    id: Uuid,
    action: Uuid,
    f: Fence,
    scope: Option<String>,
    generation: Option<String>,
    operation: String,
    n: u8,
    state: String,
    unverified: bool,
    observation: bool,
    live: bool,
}
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        action: r.get(1)?,
        f: Fence {
            session: r.get(2)?,
            turn: r.get(3)?,
            bot: r.get(4)?,
            attempt: r.get(5)?,
            epoch: r.get(6)?,
            backend: r.get(7)?,
        },
        scope: r.get(8)?,
        generation: r.get(9)?,
        operation: r.get(10)?,
        n: r.get(11)?,
        state: r.get(12)?,
        unverified: r.get(13)?,
        observation: r.get(14)?,
        live: r.get(15)?,
    })
}
impl Row {
    fn resource(&self, db: &Connection) -> Result<[u8; 32]> {
        // Bind the private checkpoint fields without copying their contents to the review DTO.
        let private = db.query_row(
            "SELECT directory,payload,receipt FROM resume_checkpoints WHERE command=?",
            [self.id],
            |r| {
                let digest = |bytes: &[u8]| *hex_core::sha256(bytes).as_bytes();
                Ok((
                    r.get::<_, Option<String>>(0)?.map(|s| digest(s.as_bytes())),
                    digest(r.get::<_, String>(1)?.as_bytes()),
                    r.get::<_, Option<Vec<u8>>>(2)?.as_deref().map(digest),
                ))
            },
        )?;
        let rev = SafeU64::from_u32(u32::from(self.n) + 1);
        receipts::digest(&(self.id, rev, self, private))
    }
    fn summary(&self) -> Result<RecoveryCheckpointSummary> {
        let max = hex_core::upgrade_recovery::DEFAULT_MAX_RECOVERY_ATTEMPTS;
        let unknown = self.operation == "external";
        let pending = self.operation == "approval";
        let status = match self.state.as_str() {
            "completed" => State::Completed,
            "cancelled" => State::Cancelled,
            "review" => State::Review,
            "halted" => State::Halted,
            "queued" if unknown || pending => State::Review,
            "queued" => State::Queued,
            _ => return Err(Error::Invalid),
        };
        let disposition = match status {
            State::Completed | State::Cancelled => Disposition::Terminal,
            State::Review if pending => Disposition::PendingHumanApprovalReview {
                reasons: vec![Reason::PendingHumanApproval],
            },
            State::Review => Disposition::OutcomeUnknownReview {
                reasons: vec![if unknown {
                    Reason::UnknownExternalWrite
                } else {
                    Reason::NonIdempotentOperation
                }],
            },
            State::Queued => Disposition::AutoResumeSafe {
                next_attempt: self.n + 1,
            },
            State::Halted => Disposition::HaltedMaxAttempts {
                attempts: self.n,
                max_attempts: max,
            },
        };
        Ok(RecoveryCheckpointSummary {
            command_id: self.id.to_string().into(),
            action_id: self.action.to_string().into(),
            session_id: self.f.session.to_string().into(),
            turn_id: self.f.turn.to_string().into(),
            attempt_count: self.n,
            max_recovery_attempts: max,
            status,
            disposition,
            has_unknown_external_write: unknown && self.unverified,
            has_pending_human_approval: pending && status == State::Review,
            idempotent_safe: !pending && !unknown,
            summary: if unknown && self.observation && self.live {
                "Live external write requires reconciliation"
            } else if unknown {
                "External write requires reconciliation"
            } else if pending {
                "Separate approval required"
            } else {
                "Local projection"
            }
            .into(),
        })
    }
}
pub(super) fn inbox(db: &Connection, resolved: bool) -> Result<Vec<NeedsYouEntry>> {
    let mut stmt = db.prepare(&format!(
        "{ROWS} WHERE ? OR c.state NOT IN ('completed','cancelled')"
    ))?;
    let mut items = vec![];
    for record in stmt.query_map([resolved], row)? {
        let r = record?;
        let entry = r.summary()?;
        if entry.status != State::Review
            && !(resolved && matches!(entry.status, State::Completed | State::Cancelled))
        {
            continue;
        }
        if r.scope.is_some() {
            match binding(db, &r) {
                Ok(()) => {}
                Err(Error::Denied) => continue,
                Err(e) => return Err(e),
            }
        }
        items.push(NeedsYouEntry {
            item_id: entry.command_id.as_str().into(),
            title: "Recovery review".into(),
            summary: entry.summary.clone(),
            severity: NeedsYouSeverity::High,
            workspace_scope_id: r.scope.map(WorkspaceScopeId::new),
            bot_id: Some(r.f.bot.to_string().into()),
            requires_host_approval_receipt: true,
            rev: SafeU64::from_u32(u32::from(r.n) + 1),
            // Commands are daemon-issued UUIDv7. Their first 48 bits encode Unix milliseconds.
            created_at_ms: safe((r.id.as_u128() >> 80) as u64)?,
            detail: NeedsYouDetail::RecoveryCheckpoint { entry },
        });
    }
    Ok(items)
}

pub(super) fn list(db: &Connection, terminal: bool) -> Result<R> {
    let mut stmt = db.prepare(&format!(
        "{ROWS} WHERE ? OR c.state NOT IN ('completed','cancelled') ORDER BY c.rowid"
    ))?;
    let mut q = RecoveryQueueSnapshot {
        entries: vec![],
        auto_resume_safe_count: 0,
        human_review_required_count: 0,
        halted_count: 0,
    };
    for record in stmt.query_map([terminal], row)? {
        let entry = record?.summary()?;
        match entry.status {
            State::Queued => q.auto_resume_safe_count += 1,
            State::Review => q.human_review_required_count += 1,
            State::Halted => q.halted_count += 1,
            _ => {}
        }
        q.entries.push(entry);
    }
    Ok(R::RecoveryCheckpointList { queue: q })
}

// Group-task admission still needs the full queue and the counts cover every row.
pub(super) fn list_response(db: &Connection, terminal: bool) -> Result<R> {
    let R::RecoveryCheckpointList { mut queue } = list(db, terminal)? else {
        return Err(Error::Invalid);
    };
    let entries = std::mem::take(&mut queue.entries);
    fit_frame_vec(entries, |entries| R::RecoveryCheckpointList {
        queue: RecoveryQueueSnapshot { entries, ..queue },
    })
}

use crate::store;
use RecoveryHumanDecision as Decision;
use rusqlite::{OptionalExtension, params};
fn lookup(db: &Connection, id: Uuid, action: Uuid) -> Result<Row> {
    db.query_row(
        &format!("{ROWS} WHERE c.command=? AND c.action=?"),
        [id, action],
        row,
    )
    .optional()?
    .ok_or(Error::Stale)
}
fn binding(db: &Connection, r: &Row) -> Result<()> {
    if r.observation {
        let session = SessionSummary::get(db, &r.f.session.to_string().into())?;
        workspace::check(db, &session)?;
        let scope = session.workspace.scope_id();
        if scope.map(|id| id.as_str()) != r.scope.as_deref()
            || scope.map(|id| workspace::generation(db, id)).transpose()? != r.generation
        {
            return Err(Error::Denied);
        }
        return Ok(());
    }
    let ok: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM resume_checkpoints c JOIN turns t ON t.id=c.turn
        JOIN sessions s ON s.id=t.session_id WHERE c.command=? AND s.workspace_scope_id IS c.scope
        AND (c.scope IS NULL OR EXISTS(SELECT 1 FROM workspace_native n JOIN workspace_bindings b USING(generation)
        WHERE n.session=s.id AND n.generation=c.generation AND n.directory=c.directory AND b.scope=c.scope)))",
        [r.id],|r|r.get(0)
    )?;
    if !ok {
        return Err(Error::Denied);
    }
    Ok(())
}
pub(super) fn resource(db: &Connection, entry: &RecoveryCheckpointSummary) -> Result<[u8; 32]> {
    let id = Uuid::try_parse(entry.command_id.as_str()).map_err(|_| Error::Denied)?;
    let action = Uuid::try_parse(entry.action_id.as_str()).map_err(|_| Error::Denied)?;
    let r = lookup(db, id, action)?;
    binding(db, &r)?;
    if entry.status != State::Review || r.summary()? != *entry {
        return Err(Error::Denied);
    }
    r.resource(db)
}
fn replay(db: &Connection, id: Uuid, key: &str, payload: &str) -> Result<Option<A>> {
    let saved = db
        .query_row(
            "SELECT checkpoint,decision_key,payload,answer FROM recovery_resolutions
         WHERE checkpoint=? OR decision_key=?",
            params![id, key],
            |r| {
                Ok((
                    r.get::<_, Uuid>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((target, k, p, answer)) = saved else {
        return Ok(None);
    };
    require(target == id && k == key && p == payload)?;
    decode(answer).map(Some)
}
impl Kernel {
    pub(super) fn resolve(
        &self,
        s: &Session,
        command: CommandId,
        action: ActionId,
        decision: Decision,
        new: Option<CommandId>,
    ) -> Result<A> {
        self.resolve_with_grant(s, command, action, decision, new, None)
    }
    pub(super) fn resolve_with_grant(
        &self,
        s: &Session,
        command: CommandId,
        action: ActionId,
        decision: Decision,
        new: Option<CommandId>,
        proof: Option<receipts::NeedsGrant>,
    ) -> Result<A> {
        let parse = |value: &str| Uuid::try_parse(value).map_err(|_| Error::Invalid);
        let (id, action) = (parse(command.as_str())?, parse(action.as_str())?);
        // Frozen desktop sends an opaque "resume-..." key. Never persist
        // arbitrary client text, nor treat that identifier as approval.
        let key = match (&new, decision) {
            (None, Decision::Abandon) => format!("abandon/{id}"),
            (Some(value), Decision::ConfirmResume)
                if value != &command && (1..=128).contains(&value.as_str().len()) =>
            {
                hex_core::sha256(value.as_str().as_bytes()).to_hex()
            }
            _ => return Err(Error::Invalid),
        };
        let payload = json(&(id, action, decision))?;
        let (k, p) = (key.clone(), payload.clone());
        let (r, prior) = self.store.db.call(move |db| {
            let r = lookup(db, id, action)?;
            binding(db, &r)?;
            Ok((r, replay(db, id, &k, &p)?))
        })?;
        if let Some(ack) = prior {
            require(proof.is_none())?;
            return Ok(ack);
        }
        require(r.summary()?.status == State::Review)?;
        if !r.observation
            && r.scope.is_some()
            && workspace::native(&self.store, r.f.session)? != r.scope
        {
            return Err(Error::Denied);
        }
        let subject = s.subject();
        let prompt = HumanReview::Recovery {
            application: self.gate.application(s)?,
            fence: r.f,
            entry: r.summary()?,
            workspace_scope_id: r.scope.clone().map(Into::into),
            generation: r.generation.clone(),
            decision,
            new_command_id: new.clone(),
        };
        let grant = self.gate.review_recovery(s, id, || match &proof {
            Some(receipt) => require(receipt.new_command_id() == new),
            None => self.host.confirm(&prompt),
        })?;
        // The writer opens BEGIN IMMEDIATE before consuming the permit.
        // Compare the reviewed fence, binding, operation and state together
        // so a stale prompt cannot authorize a replacement attempt.
        let answer = self.store.db.write(move |db| {
            binding(db, &r)?;
            if let Some(ack) = replay(db, id, &key, &payload)? {
                require(proof.is_none())?;
                return Ok(ack);
            }
            grant.consume(subject, id)?;
            require(lookup(db, id, action)? == r)?;
            if let Some(receipt) = proof {
                receipt.consume(r.resource(db)?, receipts::digest(&(decision, &new))?)?;
            }
            let event = if r.observation {
                let orphan_shadow =
                    turns::live::has_interrupted_shadow_for_turn(db, &r.f.turn.to_string())?;
                require(
                    (r.live || orphan_shadow)
                        && r.operation == "external"
                        && r.unverified
                        && r.state == "review"
                        && !r.other_review(db)?,
                )?;
                let confirm = decision == Decision::ConfirmResume;
                r.mark(db, if confirm { "completed" } else { "cancelled" })?;
                turns::resolve_live(db, r.f, confirm)?;
                if confirm {
                    "external_sealed"
                } else {
                    "review_abandoned"
                }
            } else {
                store::check(db, r.f)?;
                match decision {
                    Decision::Abandon => {
                        r.mark(db, "cancelled")?;
                        // A sibling review still needs its original fence.
                        // Only the last decision may retire the attempt.
                        if !r.other_review(db)? {
                            store::fence_cancelled(db, r.f)?;
                        }
                        "review_abandoned"
                    }
                    Decision::ConfirmResume => r.resume(db)?,
                }
            };
            let seq = store::emit(db, r.f, event, &payload)?;
            let ack = A::RecoveryCheckpointResolved {
                entry: lookup(db, id, action)?.summary()?,
                applied_decision: decision,
            };
            db.execute(
                "INSERT INTO recovery_resolutions VALUES(?,?,?,?,?,?)",
                params![id, key, payload, json(&ack)?, r.f.session, seq],
            )?;
            Ok(ack)
        })?;
        self.changes.notify();
        Ok(answer)
    }
}
impl Row {
    fn mark(&self, db: &Connection, state: &str) -> Result<()> {
        require(db.execute("UPDATE resume_checkpoints SET state=? WHERE command=? AND action=? AND turn=? AND attempt=? AND state=?",
            params![state,self.id,self.action,self.f.turn,self.f.attempt,self.state])?==1)
    }
    fn other_review(&self, db: &Connection) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM resume_checkpoints c WHERE turn=? AND command!=?
            AND NOT EXISTS(SELECT 1 FROM outbox_effects o WHERE o.command=c.command
              AND o.kind IN ('live_start','live_cancel','live_switch'))
            AND (state='review' OR (state='queued' AND operation!='note')))",
            params![self.f.turn, self.id],
            |r| r.get(0),
        )?)
    }
    fn resume(&self, db: &Connection) -> Result<&'static str> {
        let f = self.f;
        // A second independent unresolved action cannot inherit the verdict.
        // A verified late receipt remains distinct from a human resolution.
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM resume_checkpoints WHERE turn=? AND command!=?
        AND operation!='note' AND state NOT IN ('completed','cancelled'))",
            params![f.turn, self.id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::OutcomeUnknown);
        }
        let next = Fence {
            attempt: crate::ids::AttemptId::fresh(),
            epoch: f.epoch.checked_add(1).ok_or(Error::Invalid)?,
            ..f
        };
        let changed = db.execute(
            "UPDATE turns SET attempt_epoch=?
             WHERE id=? AND session_id=? AND bot_id=? AND attempt_epoch=? AND status='running'",
            params![next.epoch, f.turn, f.session, f.bot, f.epoch],
        )?;
        require(changed == 1)?;
        db.execute(
            "UPDATE attempts SET status='fenced',fenced=1 WHERE id=?",
            [f.attempt],
        )?;
        db.execute(
            "INSERT INTO attempts(id,turn_id,attempt_epoch,backend_id) VALUES(?,?,?,?)",
            params![next.attempt, f.turn, next.epoch, f.backend],
        )?;
        if self.operation == "approval" {
            db.execute(
                "UPDATE resume_checkpoints SET state='completed' WHERE command=?",
                [self.id],
            )?;
            // Re-present a request in the new epoch. This creates no tool
            // grant and dispatches no payload from the approval checkpoint.
            crate::upgrade::enqueue(db, next, crate::ids::ActionId::fresh(), "approval", "")?;
            db.execute("UPDATE resume_checkpoints SET state='review' WHERE attempt=? AND operation='approval'",[next.attempt])?;
            return Ok("approval_represented");
        }
        if self.operation == "external" {
            // Recomputed by lookup in this transaction, including digest.
            require(self.unverified)?;
            db.execute(
                "UPDATE resume_checkpoints SET state='completed' WHERE command=?",
                [self.id],
            )?;
        }
        // Keep effects.OutcomeUnknown: a human decision is not evidence
        // of an external commit. Only the pre-existing local outbox may run.
        let keys = db
            .prepare(
                "SELECT command FROM resume_checkpoints
             WHERE attempt=? AND operation='note' AND state IN ('queued','review')
             AND receipt IS NULL AND attempts<? ORDER BY rowid",
            )?
            .query_map(
                params![
                    f.attempt,
                    hex_core::upgrade_recovery::DEFAULT_MAX_RECOVERY_ATTEMPTS
                ],
                |r| r.get::<_, Uuid>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for key in keys {
            db.execute("UPDATE resume_checkpoints SET state='queued',attempts=attempts+1,attempt=? WHERE command=?",params![next.attempt,key])?;
            crate::upgrade::resume::dispatch(db, key, next)?;
        }
        require(lookup(db, self.id, self.action)?.state == "completed")?;
        Ok(if self.operation == "external" {
            "external_sealed"
        } else {
            "local_resumed"
        })
    }
}
