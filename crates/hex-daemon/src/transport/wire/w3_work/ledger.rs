use super::*;
use files::{Root, sha};
use uuid::Uuid;

pub(in crate::transport::wire) type TurnEditHost =
    Box<dyn Fn(&TurnEditRequest) -> Result<Vec<TurnEdit>> + Send + Sync>;

/// Only a registered native host can return a one-use approval for this exact proposal.
pub struct TurnEditRequest {
    pub application: Uuid,
    pub plan: ProposedPlanCard,
    pub attempt_id: Uuid,
    pub scope_id: WorkspaceScopeId,
    pub generation: String,
    pub directory: String,
    nonce: Uuid,
}

pub struct TurnEdit {
    nonce: Uuid,
    action: Uuid,
    path: String,
    pre: String,
    after: String,
    post: String,
}

impl TurnEditRequest {
    pub fn approve(
        &self,
        path: String,
        pre_sha256: String,
        content: String,
        post_sha256: String,
    ) -> TurnEdit {
        TurnEdit {
            nonce: self.nonce,
            action: Uuid::now_v7(),
            path,
            pre: pre_sha256,
            after: content,
            post: post_sha256,
        }
    }
}

impl HostServices {
    pub fn with_turn_edit(
        mut self,
        approve: impl Fn(&TurnEditRequest) -> Result<Vec<TurnEdit>> + Send + Sync + 'static,
    ) -> Self {
        self.turn_edit = Some(Box::new(approve));
        self
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS w3_edits(
        action BLOB PRIMARY KEY NOT NULL,session TEXT NOT NULL,turn TEXT NOT NULL,
        attempt BLOB NOT NULL REFERENCES attempts(id),
        generation TEXT NOT NULL REFERENCES workspace_bindings(generation) ON DELETE CASCADE,
        directory TEXT NOT NULL,path TEXT NOT NULL,pre_sha TEXT NOT NULL,post_sha TEXT NOT NULL,
        before_text TEXT NOT NULL,after_text TEXT NOT NULL,state TEXT NOT NULL,
        UNIQUE(turn,path));",
    )?;
    db.prepare("SELECT session,through_seq FROM w3_context")?;
    db.prepare("SELECT plan,session,turn,epoch,generation,body FROM w3_plans")?;
    db.prepare("SELECT action,session,turn,attempt,generation,directory,path,pre_sha,post_sha,before_text,after_text,state FROM w3_edits")?;
    Ok(())
}

fn uid(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| Error::Invalid)
}

fn pending(db: &Connection, id: &SessionId, plan: &ProposedPlanId) -> Result<ProposedPlanCard> {
    idle(db, id)?;
    let card: ProposedPlanCard = decode(
        db.query_row(
            "SELECT body FROM w3_plans WHERE session=? AND plan=?",
            params![id.as_str(), plan.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Denied)?,
    )?;
    require(
        card.session_id == *id
            && card.plan_id == *plan
            && card.status == ProposedPlanStatus::Pending,
    )?;
    Ok(card)
}

pub(super) fn review(
    k: &Kernel,
    s: &Session,
    id: SessionId,
    plan_id: ProposedPlanId,
    approved: bool,
    note: Option<String>,
) -> Result<A> {
    if let Some(text) = &note {
        valid(text.len() <= 1024 && !text.trim().is_empty() && json(text)?.len() <= 2048)?;
        inspect(text)?;
    }
    let app = k.gate.application(s)?;
    let generation = k.gate.local_generation(s)?;
    let (mut card, scope) = k.store.db.call(move |db| {
        Ok((
            pending(db, &id, &plan_id)?,
            SessionSummary::get(db, &id)?.workspace.scope_id().cloned(),
        ))
    })?;
    let mut batch = None;
    if approved && let (Some(host), Some(scope)) = (&k.host.turn_edit, scope) {
        let root = Root::load(k, s, card.session_id.clone(), scope)?;
        let plan = card.clone();
        let selected = root.clone();
        let req = k.store.db.call(move |db| {
            selected.check(db)?;
            let turn = plan.turn_id.as_ref().ok_or(Error::Invalid)?;
            // Approval follows terminal publication. Never reopen a closed live runtime.
            let attempt_id = db.query_row(
                "SELECT a.id FROM attempts a JOIN turns t ON a.turn_id=t.id AND a.attempt_epoch=t.attempt_epoch
                 JOIN w3_plans p ON p.epoch=a.attempt_epoch AND p.turn=?
                 WHERE t.id=? AND t.session_id=? AND p.plan=? AND p.generation=?
                 AND a.status='closed' AND t.status='closed'
                 AND NOT EXISTS(SELECT 1 FROM effects WHERE turn_id=t.id AND status='OutcomeUnknown')",
                params![turn.as_str(), uid(turn.as_str())?, uid(plan.session_id.as_str())?,
                    plan.plan_id.as_str(), selected.generation],
                |r| r.get(0),
            ).optional()?.ok_or(Error::Denied)?;
            Ok(TurnEditRequest {
                application: app,
                plan,
                attempt_id,
                scope_id: selected.scope,
                generation: selected.generation,
                directory: selected.directory,
                nonce: Uuid::now_v7(),
            })
        })?;
        let edits = host(&req)?;
        if !edits.is_empty() {
            valid(edits.len() <= 32 && edits.iter().all(|edit| edit.nonce == req.nonce))?;
            batch = Some((root, req.attempt_id, edits));
        }
    }
    let _guard = k
        .store
        .scm
        .admission
        .try_read()
        .map_err(|_| Error::Denied)?;
    require(k.gate.local_generation(s)? == generation)?;
    dispatch(k, false, move |db| {
        require(pending(db, &card.session_id, &card.plan_id)? == card)?;
        let ledger = if let Some((root, attempt, edits)) = batch {
            let turn = card.turn_id.clone().ok_or(Error::Invalid)?;
            Some(TurnCheckpointLedger::reserve(
                db, root, turn, attempt, edits,
            )?)
        } else {
            None
        };
        card.status = if approved {
            ProposedPlanStatus::Approved
        } else {
            ProposedPlanStatus::RevisionRequested
        };
        card.revision_note = note;
        card.updated_at_ms = now()?;
        db.execute(
            "UPDATE w3_plans SET body=? WHERE plan=?",
            params![json(&card)?, card.plan_id.as_str()],
        )?;
        Ok((A::ProposedPlanReviewed { plan: card }, ledger))
    })
}

// Two durable commits in one writer job. A reader must never reconcile an in-flight intent.
fn dispatch(
    k: &Kernel,
    undo: bool,
    prepare: impl FnOnce(&Connection) -> Result<(A, Option<TurnCheckpointLedger>)> + Send + 'static,
) -> Result<A> {
    use rusqlite::TransactionBehavior::Immediate;
    k.store.db.call(move |db| {
        let tx = db.transaction_with_behavior(Immediate)?;
        let (ack, mut ledger) = prepare(&tx)?;
        if let Some(batch) = &mut ledger {
            batch.preflight(&tx, undo)?;
        }
        tx.commit()?;
        if let Some(mut ledger) = ledger {
            let tx = db.transaction_with_behavior(Immediate)?;
            let rejection = ledger.apply(&tx, undo).map_err(|err| match err {
                Error::Database(_) => Error::OutcomeUnknown,
                other => other,
            })?;
            tx.commit().map_err(|_| Error::OutcomeUnknown)?;
            if let Some(error) = rejection {
                return Err(error);
            }
        }
        Ok(ack)
    })
}

// Bind the durable intent to the exact staged inode before publishing. Equal bytes are insufficient.
#[derive(serde::Serialize, serde::Deserialize)]
struct EditPublication {
    action: Uuid,
    before: files::Version,
    after: files::Version,
}
record!(EditPublication, Uuid, action);

struct Edit {
    action: Uuid,
    path: String,
    before: String,
    after: String,
    pre: String,
    post: String,
}
struct TurnCheckpointLedger {
    root: Root,
    turn: TurnId,
    edits: Vec<Edit>,
    locks: Vec<files::Locked>,
}
impl TurnCheckpointLedger {
    // Persist the one-use claim before I/O. A crash leaves an unconfirmed claim, never a receipt.
    fn reserve(
        db: &Connection,
        root: Root,
        turn: TurnId,
        attempt: Uuid,
        edits: Vec<TurnEdit>,
    ) -> Result<Self> {
        root.check(db)?;
        let mut batch = Self {
            root,
            turn,
            edits: vec![],
            locks: vec![],
        };
        let shield = batch.root.shield()?;
        if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
            return Err(Error::Denied);
        }
        let mut names = std::collections::HashSet::new();
        for e in edits {
            files::check_write_path(&shield, &e.path, &e.after)?;
            valid(
                names.insert(e.path.to_lowercase()) && sha(&e.after) == e.post && e.pre != e.post,
            )?;
            let before = batch.root.text(&e.path)?;
            require(sha(&before) == e.pre)?;
            db.execute(
                "INSERT INTO w3_edits VALUES(?,?,?,?,?,?,?,?,?,?,?,'reserved')",
                params![
                    e.action,
                    batch.root.session.as_str(),
                    batch.turn.as_str(),
                    attempt,
                    batch.root.generation,
                    batch.root.directory,
                    e.path,
                    e.pre,
                    e.post,
                    before,
                    e.after
                ],
            )?;
            batch.edits.push(Edit {
                action: e.action,
                path: e.path,
                before,
                after: e.after,
                pre: e.pre,
                post: e.post,
            });
        }
        valid(json(&batch.snapshot(true)?)?.len() < MAX_FRAME - 1024)?;
        Ok(batch)
    }
    fn load(db: &Connection, root: Root, turn: TurnId, reconcile: bool) -> Result<Self> {
        root.check(db)?;
        idle(db, &root.session)?;
        let mut stmt = db.prepare(
            "SELECT w.action,w.path,w.before_text,w.after_text,w.pre_sha,w.post_sha,w.state,
             EXISTS(SELECT 1 FROM effects e WHERE e.id=w.action AND e.action_key=w.action
               AND e.turn_id=t.id AND e.attempt_id=w.attempt AND lower(hex(e.digest))=w.post_sha AND e.status='Committed')
             FROM w3_edits w JOIN attempts a ON a.id=w.attempt JOIN turns t ON a.turn_id=t.id
             JOIN w3_plans p ON p.turn=w.turn AND p.session=w.session AND p.generation=w.generation
             WHERE t.id=? AND t.session_id=? AND t.status='closed' AND a.status='closed'
             AND a.attempt_epoch=t.attempt_epoch AND p.epoch=a.attempt_epoch
             AND w.session=? AND w.turn=? AND w.generation=? AND w.directory=?
             AND w.state NOT IN ('reverted','unapplied') ORDER BY w.path")?;
        let rows = stmt
            .query_map(
                params![
                    uid(turn.as_str())?,
                    uid(root.session.as_str())?,
                    root.session.as_str(),
                    turn.as_str(),
                    root.generation,
                    root.directory
                ],
                |r| {
                    Ok((
                        Edit {
                            action: r.get(0)?,
                            path: r.get(1)?,
                            before: r.get(2)?,
                            after: r.get(3)?,
                            pre: r.get(4)?,
                            post: r.get(5)?,
                        },
                        r.get::<_, String>(6)?,
                        r.get::<_, bool>(7)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let claimed: u32 = db.query_row(
            "SELECT count(*) FROM w3_edits WHERE turn=? AND session=? AND state NOT IN ('reverted','unapplied')",
            params![turn.as_str(), root.session.as_str()], |r| r.get(0),
        )?;
        if claimed as usize != rows.len() {
            return Err(Error::OutcomeUnknown);
        }
        let mut edits = Vec::new();
        for (e, state, receipt) in rows {
            files::validate(&e.path, &e.before)?;
            files::validate(&e.path, &e.after)?;
            require(sha(&e.before) == e.pre && sha(&e.after) == e.post && e.pre != e.post)?;
            match (state.as_str(), receipt) {
                ("applied", true) => (),
                ("reserved", false) | ("reverting", true) if reconcile => {
                    // Native re-selection is required after restart. Reconciliation never writes a file.
                    let disk = root.text(&e.path).map_err(|_| Error::Stale)?;
                    let digest = sha(&disk);
                    require(digest == e.pre || digest == e.post)?;
                    let applied = digest == e.post;
                    let published = applied != receipt;
                    let binding =
                        EditPublication::find(db, &e.action)?.ok_or(Error::OutcomeUnknown)?;
                    let current = root.current(&e.path).map_err(|_| Error::Stale)?;
                    require(
                        &current
                            == if published {
                                &binding.after
                            } else {
                                &binding.before
                            },
                    )?;
                    if receipt && !published {
                        EditPublication {
                            action: e.action,
                            before: binding.after,
                            after: binding.before,
                        }
                        .save(db)?;
                    }
                    e.record(db, &turn, receipt, applied)?;
                    if !applied {
                        continue;
                    }
                }
                _ => return Err(Error::OutcomeUnknown),
            }
            edits.push(e);
        }
        Ok(Self {
            root,
            turn,
            edits,
            locks: vec![],
        })
    }
    fn preflight(&mut self, db: &Connection, undo: bool) -> Result<()> {
        require(!self.edits.is_empty())?;
        self.edits.sort_by(|a, b| a.path.cmp(&b.path));
        for e in &self.edits {
            let expected = if undo { &e.post } else { &e.pre };
            let mut lock = self.root.lock(&e.path, expected)?;
            let before = lock.version();
            if undo {
                require(EditPublication::find(db, &e.action)?.is_some_and(|v| v.after == before))?;
            }
            let after =
                self.root
                    .prepare(&e.path, if undo { &e.before } else { &e.after }, &mut lock)?;
            EditPublication {
                action: e.action,
                before,
                after,
            }
            .save(db)?;
            self.locks.push(lock);
        }
        Ok(())
    }
    fn apply(&mut self, db: &Connection, undo: bool) -> Result<Option<Error>> {
        self.root.check(db)?;
        idle(db, &self.root.session)?;

        let count: u32=db.query_row(
            "SELECT count(*) FROM w3_edits WHERE session=? AND turn=? AND generation=? AND directory=? AND state=?",
            params![self.root.session.as_str(),self.turn.as_str(),self.root.generation,self.root.directory,if undo{"reverting"}else{"reserved"}],
            |r| r.get(0),
        )?;
        require(count as usize == self.edits.len())?;
        #[cfg(test)]
        interrupted::at(&self.root, 0)?;
        for (e, lock) in self.edits.iter().zip(&mut self.locks) {
            if let Err(error) = self.root.recheck(&e.path, lock) {
                return self.reject(db, undo, 0, error);
            }
        }
        for (i, e) in self.edits.iter().enumerate() {
            let next = if undo { &e.before } else { &e.after };
            if let Err(error) = self.root.replace(&e.path, next, Some(&mut self.locks[i])) {
                return self.reject(db, undo, i, error);
            }
            #[cfg(test)]
            interrupted::at(&self.root, i + 1)?;
        }
        for e in &self.edits {
            require(EditPublication::get(db, &e.action)?.after == self.root.current(&e.path)?)?;
            e.record(db, &self.turn, undo, !undo)?;
        }
        Ok(None)
    }
    // Commit the verified compensation before returning the original conflict to the caller.
    fn reject(
        &mut self,
        db: &Connection,
        undo: bool,
        published: usize,
        error: Error,
    ) -> Result<Option<Error>> {
        if matches!(error, Error::OutcomeUnknown) {
            return Err(error);
        }
        for (done, lock) in self.edits[..published].iter().zip(&mut self.locks).rev() {
            let prior = if undo { &done.after } else { &done.before };
            self.root
                .replace(&done.path, prior, Some(lock))
                .and_then(|()| self.root.recheck(&done.path, lock))
                .map_err(|_| Error::OutcomeUnknown)?;
        }
        for (e, lock) in self.edits.iter().zip(&self.locks) {
            if undo {
                // Only a pinned original or our own compensation can restore a rollback receipt.
                EditPublication {
                    action: e.action,
                    before: EditPublication::get(db, &e.action)?.after,
                    after: lock.version(),
                }
                .save(db)?;
            }
            e.record(db, &self.turn, undo, undo)?;
        }
        Ok(Some(error))
    }
    fn snapshot(&self, available: bool) -> Result<TurnDiffSnapshot> {
        let files = self
            .edits
            .iter()
            .map(|edit| {
                let mut entry = edit.diff()?;
                entry.current_sha256 = self.root.live_sha256(&edit.path);
                Ok(entry)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(TurnDiffSnapshot {
            session_id: self.root.session.clone(),
            turn_id: Some(self.turn.clone()),
            checkpoint_available: available,
            total_added_lines: files.iter().map(|f| f.added_lines).sum(),
            total_removed_lines: files.iter().map(|f| f.removed_lines).sum(),
            files,
            generated_at_ms: now()?,
        })
    }
}
impl Edit {
    fn record(&self, db: &Connection, turn: &TurnId, undo: bool, applied: bool) -> Result<()> {
        if !undo && applied {
            let digest = hex_core::sha256(self.after.as_bytes());
            if db.execute(
                "INSERT INTO effects SELECT action,?,attempt,action,'Committed',?
                 FROM w3_edits WHERE action=? AND state='reserved'",
                params![uid(turn.as_str())?, digest.as_bytes(), self.action],
            )? != 1
            {
                return Err(Error::OutcomeUnknown);
            }
        }
        // A verified reversal is receipted by this action's immutable pre_sha and reverted state.
        let state = match (undo, applied) {
            (_, true) => "applied",
            (true, false) => "reverted",
            (false, false) => "unapplied",
        };
        if db.execute(
            "UPDATE w3_edits SET state=? WHERE action=? AND state=?",
            params![
                state,
                self.action,
                if undo { "reverting" } else { "reserved" }
            ],
        )? != 1
        {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }

    fn diff(&self) -> Result<DiffFileEntry> {
        let old: Vec<_> = self.before.split_inclusive('\n').collect();
        let new: Vec<_> = self.after.split_inclusive('\n').collect();
        let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(new[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old = &old[prefix..old.len() - suffix];
        let new = &new[prefix..new.len() - suffix];
        let (m, n) = (old.len(), new.len());
        // A serialized DiffLine is at least 48 bytes. Bound the LCS matrix before allocating.
        valid(m.max(n) <= MAX_FRAME / 48)?;
        let mut common = vec![vec![0u16; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                common[i][j] = if old[i] == new[j] {
                    common[i + 1][j + 1] + 1
                } else {
                    common[i + 1][j].max(common[i][j + 1])
                };
            }
        }
        let start = prefix as u32 + 1;
        let mut lines = vec![];
        let (mut i, mut j) = (0, 0);
        while i < m || j < n {
            let a = Some(start + i as u32);
            let b = Some(start + j as u32);
            let (kind, old_line, new_line, text) = if i < m && j < n && old[i] == new[j] {
                i += 1;
                j += 1;
                (DiffLineKind::Context, a, b, old[i - 1])
            } else if j == n || i < m && common[i + 1][j] >= common[i][j + 1] {
                i += 1;
                (DiffLineKind::Removed, a, None, old[i - 1])
            } else {
                j += 1;
                (DiffLineKind::Added, None, b, new[j - 1])
            };
            lines.push(DiffLine {
                kind,
                old_line,
                new_line,
                text: text.trim_end_matches('\n').into(),
            });
        }
        let header = format!(
            "@@ -{},{m} +{},{n} @@",
            prefix + usize::from(m > 0),
            prefix + usize::from(n > 0)
        );
        Ok(DiffFileEntry {
            relative_path: self.path.clone(),
            added_lines: n as u32 - u32::from(common[0][0]),
            removed_lines: m as u32 - u32::from(common[0][0]),
            binary: false,
            hunks: vec![DiffHunk {
                hunk_id: self.action.to_string(),
                header,
                lines,
            }],
            current_sha256: None,
        })
    }
}

fn root(k: &Kernel, s: &Session, id: SessionId) -> Result<Root> {
    let key = id.clone();
    let scope = k.store.db.call(move |db| {
        idle(db, &key)?
            .workspace
            .scope_id()
            .cloned()
            .ok_or(Error::Denied)
    })?;
    Root::load(k, s, id, scope)
}

pub(super) fn diff(k: &Kernel, s: &Session, id: SessionId, turn: Option<TurnId>) -> Result<R> {
    let root = root(k, s, id.clone())?;
    let v2_root = crate::upgrade::data_root(&k.store.root).to_path_buf();
    k.store.db.write(move |db| {
        let mut stmt =
            db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC")?;
        for row in stmt.query_map([id.as_str()], |r| r.get(0))? {
            let entry: TimelineEntry = decode(row?)?;
            match entry.kind {
                TimelineEntryKind::WorkspaceChanged { .. } => break,
                TimelineEntryKind::AssistantMessage { turn_id, .. }
                    if turn.as_ref().is_none_or(|t| *t == turn_id) =>
                {
                    if let Some(diff) = shadow_facade::shadow_diff(&v2_root, &root, &id, &turn_id)?
                    {
                        return Ok(R::TurnDiff { diff });
                    }
                    let ledger = TurnCheckpointLedger::load(db, root, turn_id, true)?;
                    let available = !ledger.edits.is_empty()
                        && ledger.edits.iter().all(|e| {
                            ledger.root.text(&e.path).is_ok_and(|v| sha(&v) == e.post)
                                && EditPublication::get(db, &e.action).is_ok_and(|v| {
                                    ledger
                                        .root
                                        .current(&e.path)
                                        .is_ok_and(|current| v.after == current)
                                })
                        });
                    return Ok(R::TurnDiff {
                        diff: ledger.snapshot(available)?,
                    });
                }
                _ => {}
            }
        }
        Err(Error::Rpc(ErrorCode::NotFound))
    })
}

pub(super) fn revert(k: &Kernel, s: &Session, id: SessionId, turn: TurnId) -> Result<A> {
    let _guard = k
        .store
        .scm
        .admission
        .try_read()
        .map_err(|_| Error::Denied)?;
    let root = root(k, s, id.clone())?;
    let v2_root = crate::upgrade::data_root(&k.store.root).to_path_buf();
    let sid = id.clone();
    let tid = turn.clone();
    let shadow_root = root.clone();
    let shadow_ack = k.store.db.write(move |db| {
        shadow_root.check(db)?;
        if shadow_facade::has_active_turn(db, &sid)? {
            return Err(Error::Stale);
        }
        idle(db, &sid)?;
        if !shadow_facade::turn_belongs_to_session(db, &sid, &tid)? {
            return Ok(None);
        }
        let Some(ack) = shadow_facade::shadow_revert_checkpoint(
            &v2_root,
            &shadow_root,
            sid.clone(),
            tid.clone(),
        )?
        else {
            return Ok(None);
        };
        db.execute(
            "UPDATE w3_edits SET state='reverted' WHERE session=? AND turn=? AND state='applied'",
            params![sid.as_str(), tid.as_str()],
        )?;
        Ok(Some(ack))
    })?;
    if let Some(ack) = shadow_ack {
        return Ok(ack);
    }
    dispatch(k, true, move |db| {
        let ledger = TurnCheckpointLedger::load(db, root, turn.clone(), false)?;
        for e in &ledger.edits {
            require(
                db.execute(
                    "UPDATE w3_edits SET state='reverting' WHERE action=? AND state='applied'",
                    [e.action],
                )? == 1,
            )?;
        }
        let ack = A::TurnCheckpointReverted {
            session_id: id,
            turn_id: turn,
            reverted_files: ledger.edits.iter().map(|e| e.path.clone()).collect(),
            reverted_at_ms: now()?,
        };
        Ok((ack, Some(ledger)))
    })
}

pub(super) fn sync_w3_edit_row(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
    rel_path: &str,
    reverted_text: &str,
    version: files::Version,
) -> Result<()> {
    let row = db
        .query_row(
            "SELECT action, pre_sha FROM w3_edits WHERE session=? AND turn=? AND path=? AND state='applied'",
            params![session_id.as_str(), turn_id.as_str(), rel_path],
            |r| Ok((r.get::<_, Uuid>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((action, pre_sha)) = row else {
        return Ok(());
    };
    let new_sha = sha(reverted_text);
    if new_sha == pre_sha {
        db.execute(
            "UPDATE w3_edits SET state='reverted' WHERE action=? AND state='applied'",
            [action],
        )?;
    } else {
        let digest = hex_core::sha256(reverted_text.as_bytes());
        db.execute(
            "UPDATE w3_edits SET after_text=?, post_sha=? WHERE action=? AND state='applied'",
            params![reverted_text, new_sha, action],
        )?;
        db.execute(
            "UPDATE effects SET digest=? WHERE id=?",
            params![digest.as_bytes(), action],
        )?;
        if let Some(prev) = EditPublication::find(db, &action)? {
            EditPublication {
                action,
                before: prev.before,
                after: version,
            }
            .save(db)?;
        }
    }
    Ok(())
}

pub(super) fn revert_w3_edit_hunk(
    db: &Connection,
    root: &Root,
    req: shadow_facade::HunkRevertRequest,
    locked: &mut files::Locked,
    live_text: &str,
) -> Result<A> {
    let ledger = TurnCheckpointLedger::load(db, root.clone(), req.turn_id.clone(), false)?;
    let edit = ledger
        .edits
        .iter()
        .find(|e| e.path == req.rel_path)
        .ok_or(Error::Rpc(ErrorCode::NotFound))?;
    let diff_entry = edit.diff()?;
    let diff_hunk = diff_entry
        .hunks
        .get(req.hunk_index as usize)
        .ok_or(Error::Rpc(ErrorCode::NotFound))?;
    let patch_hunk = crate::scm::shadow_diff::patch_hunk_from_diff_hunk(diff_hunk);
    let reverted_text = hex_core::patch_engine::revert_single_hunk(live_text, &patch_hunk)
        .map_err(|_| Error::Stale)?;
    root.replace(&req.rel_path, &reverted_text, Some(locked))?;
    let new_sha = sha(&reverted_text);
    sync_w3_edit_row(
        db,
        &req.session_id,
        &req.turn_id,
        &req.rel_path,
        &reverted_text,
        locked.version(),
    )?;
    Ok(A::TurnHunkReverted {
        session_id: req.session_id,
        turn_id: req.turn_id,
        rel_path: req.rel_path,
        hunk_index: req.hunk_index,
        new_sha256: Sha256Hex::new(new_sha),
        reverted_at_ms: now()?,
    })
}

#[cfg(test)]
mod interrupted;
