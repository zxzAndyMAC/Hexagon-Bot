//! R11/H02 owner decision. Protected intent and direct adapter receipt belong to
//! one usage identity. Settlement can replay that receipt without invoking a model.
use super::*;
use crate::provider::{handoff::sha256, ChatRequest};
use rusqlite::TransactionBehavior;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    reference: ViewRef,
    block: String,
    snapshot: String,
}

impl View {
    fn seal(selection: &Selection) -> Result<Self, TurnError> {
        Ok(Self {
            reference: selection.reference()?,
            block: sha256(&selection.block())?,
            snapshot: sha256(&selection.snapshot)?,
        })
    }
    fn verify(&self, db: &Db) -> Result<Selection, TurnError> {
        let s = stored(db, &self.reference)?;
        if sha256(&s.block())? != self.block || sha256(&s.snapshot)? != self.snapshot {
            return Err(refused("hook_receipt_mismatch"));
        }
        Ok(s)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    version: u8,
    project: String,
    agent: String,
    stage: Option<String>,
    root: i64,
    turn: i64,
    envelope: i64,
    review: Option<(i64, bool)>,
    request_sha256: String,
    #[serde(default)]
    expected_local_sha256: Option<String>,
    views: Vec<View>,
}

impl Intent {
    pub(crate) fn new(
        ctx: &ToolContext,
        req: &ChatRequest,
        envelope: i64,
        review: Option<(i64, bool)>,
    ) -> Result<Self, TurnError> {
        Ok(Self {
            version: 1,
            project: ctx.project_id.clone(),
            agent: ctx.agent_id.clone(),
            stage: ctx.stage_run_id.clone(),
            root: ctx
                .activation_root_turn_id
                .ok_or_else(|| refused("hook_missing_activation"))?,
            turn: ctx
                .trigger_turn_id
                .ok_or_else(|| refused("hook_missing_turn"))?,
            envelope,
            review,
            request_sha256: sha256(req)?,
            expected_local_sha256: Some(crate::provider::handoff::scripted_receipt(req)?),
            views: ctx
                .hook_view
                .iter()
                .map(View::seal)
                .collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn verify_span(&self, db: &Db) -> Result<(), TurnError> {
        db.verify_envelope_span(&self.project, self.envelope)?;
        Ok(())
    }
    pub(crate) fn view_hash(&self) -> Result<String, TurnError> {
        Ok(sha256(&self.views)?)
    }

    /// Usage owns the IMMEDIATE transaction. No delivery fact exists at admission.
    pub(crate) fn bind(&self, db: &Db, id: &str) -> Result<(), TurnError> {
        if db.conn().is_autocommit() {
            return Err(refused("hook_attempt_transaction_missing"));
        }
        self.validate(db, id)?;
        // R11 round-2 review: a prior attempt that crashed inside credential
        // preparation can hold a still-'pending' row on this envelope forever.
        // Before refusing, reconcile each stale row on the same attempt
        // boundary: an intact, unconsumed preparation receipt proves zero
        // handoff and settles not_sent; anything else stays unresolved.
        let stale: Vec<String> = db.conn().prepare(
            "SELECT request_id FROM usage WHERE origin_event_id=?1 AND project_id=?2 AND request_id!=?3 AND record_kind='request' AND origin_kind='request_envelope' AND request_state='pending'")?
            .query_map(params![self.envelope,self.project,id],|r|r.get(0))?
            .collect::<Result<_,_>>()?;
        for prior in &stale {
            crate::usage::mark_request_unknown(db, &self.project, prior)?;
        }
        let unresolved:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM usage WHERE origin_event_id=?1 AND project_id=?2 AND request_id!=?3 AND record_kind='request' AND origin_kind='request_envelope' AND request_state IN ('pending','outcome_unknown'))",params![self.envelope,self.project,id],|r|r.get(0))?;
        if unresolved {
            return Err(refused("outbound_prior_attempt_unresolved"));
        }
        let initial = Record {
            attempt: id.into(),
            intent: self.clone(),
            accepted: None,
            receipt_sha256: None,
        };
        let stage = crate::usage::verified_preparation(db, id)?;
        let n = db.conn().execute("UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND request_state='pending' AND error_code IS NULL AND origin_ref=?3 AND (source IS NULL OR source!='kernel')",
            params![id, serde_json::to_string(&initial)?,stage])?;
        if n != 1 {
            return Err(refused("hook_attempt_rebound"));
        }
        Ok(())
    }

    fn validate(&self, db: &Db, id: &str) -> Result<i64, TurnError> {
        if self.version != 1 {
            return Err(refused("hook_attempt_version"));
        }
        let (row,env):(i64,String)=db.conn().query_row("SELECT u.id,e.payload FROM usage u JOIN events e ON e.id=u.origin_event_id
            WHERE u.request_id=?1 AND u.record_kind='request' AND u.origin_kind='request_envelope'
            AND u.origin_event_id=?2 AND u.project_id=?3 AND u.agent_id=?4 AND u.stage_run_id IS ?5 AND u.origin_root=?6
            AND e.project_id=u.project_id AND e.agent_id=u.agent_id AND e.stage_run_id IS u.stage_run_id AND e.root_turn_id=u.origin_root
            AND EXISTS(SELECT 1 FROM events t WHERE t.id=?7 AND t.kind='turn_started'
                AND t.project_id=u.project_id AND t.agent_id=u.agent_id AND t.stage_run_id IS u.stage_run_id
                AND coalesce(json_extract(t.payload,'$.activation_root_turn_id'),t.id)=u.origin_root)
            AND e.kind='system' AND json_extract(e.payload,'$.kind')='request_envelope' AND u.request_state!='not_sent'
            AND coalesce(json_extract(e.payload,'$.outbound_purpose'),u.purpose)=u.purpose",
            params![id,self.envelope,self.project,self.agent,self.stage,self.root,self.turn], |r| Ok((r.get(0)?,r.get(1)?)))?;
        let env: serde_json::Value = serde_json::from_str(&env)?;
        if env["outbound_request_sha256"].as_str() != Some(&self.request_sha256)
            || env["outbound_view_sha256"].as_str() != Some(self.view_hash()?.as_str())
        {
            return Err(refused("hook_attempt_envelope_mismatch"));
        }
        if let Some((claim, first)) = self.review {
            let field = if first {
                "task_closeout_check_id"
            } else {
                "task_closeout_continuation_of"
            };
            if env[field].as_i64() != Some(claim)
                || env["closeout_request_sha256"].as_str() != Some(&self.request_sha256)
            {
                return Err(refused("hook_closeout_binding_mismatch"));
            }
            let valid:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE id=?1 AND project_id=?2 AND agent_id=?3 AND stage_run_id IS ?4 AND json_extract(payload,'$.activation_root_turn_id')=?5 AND kind='system' AND json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='reserved')",params![claim,self.project,self.agent,self.stage,self.root],|r|r.get(0))?;
            if !valid {
                return Err(refused("hook_closeout_binding_mismatch"));
            }
        } else if !env["task_closeout_check_id"].is_null()
            || !env["task_closeout_continuation_of"].is_null()
        {
            return Err(refused("hook_closeout_binding_mismatch"));
        }
        Ok(row)
    }

    /// Re-read the committed intent under the final writer fence. The interval
    /// between admission commit and the receiver lease can contain another writer.
    pub(crate) fn verify_bound(&self, db: &Db, id: &str) -> Result<(), TurnError> {
        self.verify_span(db)?;
        self.validate(db, id)?;
        let (_, row) = record(db, id)?;
        let pending:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM usage WHERE request_id=?1 AND request_state='pending' AND error_code IS NULL)",[id],|r|r.get(0))?;
        if !pending
            || row.accepted.is_some()
            || row.receipt_sha256.is_some()
            || sha256(&row.intent)? != sha256(self)?
        {
            return Err(refused("outbound_admission_changed"));
        }
        Ok(())
    }
    pub(crate) fn recheck(
        &self,
        db: &Db,
        ctx: &ToolContext,
        req: &ChatRequest,
    ) -> Result<(), TurnError> {
        if sha256(req)? != self.request_sha256 {
            return Err(refused("hook_attempt_view_mismatch"));
        }
        if self.views.is_empty() {
            return Ok(());
        }
        let at = req
            .messages
            .len()
            .checked_sub(2)
            .ok_or_else(|| refused("hook_attempt_view_mismatch"))?;
        let message = &req.messages[at];
        if message.role != Role::User || self.views.len() != message.content.len() {
            return Err(refused("hook_attempt_view_mismatch"));
        }
        for (view, block) in self.views.iter().zip(&message.content) {
            let s = restore(
                db,
                ctx,
                ctx.hook_session.as_deref().unwrap_or_default(),
                &view.reference,
            )?;
            if !std::path::Path::new(&s.snapshot.canonical_source)
                .canonicalize()
                .is_ok_and(|path| path.starts_with(&ctx.repo_root))
            {
                return Err(refused("hook_receiver_source_outside_fixture"));
            }
            if sha256(&s.snapshot)? != view.snapshot
                || sha256(block)? != view.block
                || sha256(&s.block())? != view.block
            {
                return Err(refused("hook_attempt_view_mismatch"));
            }
            s.recheck(db, ctx)?;
            // revision17 (msg_a28e6be3121e via msg_1d9a8f42260e, item 3): no
            // freeze mark is written here. This block runs inside the receiver
            // lease's Immediate transaction (turn/outbound.rs _db_scope), which
            // is dropped uncommitted — the rev16 closeout proved the pre-take
            // UPDATE that claimed to be the freeze act was a dead write rolled
            // back with the lease (alternative rejected: keeping it as a
            // "transient draft" — nothing inside the lease reads it; keys are
            // deduplicated so a later view's recheck can never observe it).
            // The durable marks are written only by prior_view's
            // admission-entry settle and reconcile()'s verified-wire
            // attestation; freeze_state is their projection.
        }
        Ok(())
    }
}

pub(crate) fn envelope_fields(
    payload: &mut serde_json::Value,
    round: usize,
    req: &ChatRequest,
    view: &[Selection],
) -> Result<(), TurnError> {
    let seals = view.iter().map(View::seal).collect::<Result<Vec<_>, _>>()?;
    payload["outbound_round"] = json!(round);
    payload["outbound_request_sha256"] = json!(sha256(req)?);
    payload["outbound_view_sha256"] = json!(sha256(&seals)?);
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    attempt: String,
    intent: Intent,
    accepted: Option<String>,
    #[serde(default)]
    receipt_sha256: Option<String>,
}

fn record(db: &Db, id: &str) -> Result<(String, Record), TurnError> {
    let raw:String=db.conn().query_row("SELECT origin_ref FROM usage WHERE request_id=?1 AND origin_kind='request_envelope' AND record_kind='request' AND request_state!='not_sent'",[id],|r|r.get(0))?;
    let record: Record = serde_json::from_str(&raw)?;
    if record.attempt != id {
        return Err(refused("hook_attempt_rebound"));
    }
    Ok((raw, record))
}

/// R11 round-2 review (no-hook explicit retry): a public dispatch event may
/// exist while the local takeover witness — the bound `origin_ref` record —
/// is missing or damaged. The public record alone must never substitute for
/// it: re-verify the attempt identity, the original envelope binding, and the
/// complete input digest before any retry is admitted.
pub(crate) fn verify_local_witness(
    db: &Db,
    project: &str,
    agent: &str,
    stage: Option<&str>,
    attempt: &str,
    envelope: i64,
) -> Result<bool, TurnError> {
    use rusqlite::OptionalExtension;
    let raw: Option<String> = db
        .conn()
        .query_row(
            "SELECT u.origin_ref FROM usage u WHERE u.project_id=?1 AND u.agent_id=?2 AND u.stage_run_id IS ?3 AND u.request_id=?4 AND u.record_kind='request' AND u.origin_kind='request_envelope' AND u.origin_event_id=?5 AND u.request_state!='not_sent'",
            params![project, agent, stage, attempt, envelope],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(raw) = raw else {
        return Ok(false);
    };
    let Ok(row) = serde_json::from_str::<Record>(&raw) else {
        return Ok(false);
    };
    if row.attempt != attempt
        || row.intent.version != 1
        || row.intent.envelope != envelope
        || row.intent.project != project
        || row.intent.agent != agent
        || row.intent.stage.as_deref() != stage
    {
        return Ok(false);
    }
    let stored: Option<String> = db
        .conn()
        .query_row(
            "SELECT payload FROM events WHERE id=?1 AND project_id=?2 AND agent_id=?3 AND stage_run_id IS ?4 AND kind='system' AND json_extract(payload,'$.kind')='request_envelope'",
            params![envelope, project, agent, stage],
            |r| r.get(0),
        )
        .optional()?;
    let Some(stored) = stored else {
        return Ok(false);
    };
    let env = db.hydrate_payload(project, serde_json::from_str(&stored).unwrap_or_default());
    Ok(env["outbound_request_sha256"].as_str() == Some(row.intent.request_sha256.as_str()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Original {
    pub envelope: i64,
    pub attempt: String,
}

impl Original {
    /// Check the protected original attempt and every materialized receiver relation.
    /// This is a read-only check on an old failure. Live authority is checked separately.
    pub(crate) fn verify(
        &self,
        db: &Db,
        ctx: &ToolContext,
        req: &ChatRequest,
        selected: &[Selection],
        call: usize,
        round: usize,
    ) -> Result<(), TurnError> {
        let (_, rec) = record(db, &self.attempt)?;
        let intent = &rec.intent;
        intent.verify_span(db)?;
        let usage = intent.validate(db, &self.attempt)?;
        let seals = selected
            .iter()
            .map(View::seal)
            .collect::<Result<Vec<_>, _>>()?;
        let positions: bool = db.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM usage u JOIN events e ON e.id=u.origin_event_id
             WHERE u.id=?1 AND u.request_state IN ('failed','interrupted') AND e.id=?2
               AND json_extract(e.payload,'$.call')=?3 AND json_extract(e.payload,'$.outbound_round')=?4)",
            params![usage,self.envelope,i64::try_from(call).ok(),i64::try_from(round).ok()], |r| r.get(0))?;
        if !positions
            || seals.is_empty()
            || intent.project != ctx.project_id
            || intent.agent != ctx.agent_id
            || intent.stage != ctx.stage_run_id
            || Some(intent.root) != ctx.activation_root_turn_id
            || intent.envelope != self.envelope
            || intent.request_sha256 != sha256(req)?
            || intent.view_hash()? != sha256(&seals)?
        {
            return Err(refused("hook_original_attempt_mismatch"));
        }
        for v in &intent.views {
            let digest = rec.witness(v)?;
            let found: bool = db.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM hook_skill_delivery_attempts
                 WHERE execution_key=?1 AND usage_row_id=?2 AND envelope_id=?3 AND witness_sha256=?4)",
                params![v.reference.execution,usage,self.envelope,digest], |r| r.get(0))?;
            if !found {
                return Err(refused("hook_original_witness_missing"));
            }
        }
        Ok(())
    }
}

impl Record {
    fn seal(&self, wire: &str) -> Result<String, TurnError> {
        Ok(sha256(&(
            "outbound-acceptance/v2",
            &self.attempt,
            &self.intent,
            wire,
        ))?)
    }
    fn verified_wire(&self) -> Result<&str, TurnError> {
        let wire = self
            .accepted
            .as_ref()
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or_else(|| refused("hook_witness_missing"))?;
        if self.intent.expected_local_sha256.as_deref() != Some(wire.as_str())
            || self.receipt_sha256.as_deref() != Some(self.seal(wire)?.as_str())
        {
            return Err(refused("hook_witness_conflict"));
        }
        Ok(wire)
    }
    fn witness(&self, view: &View) -> Result<String, TurnError> {
        let wire = self.verified_wire()?;
        Ok(sha256(&(
            "hook-skill-delivery/v1",
            &self.attempt,
            &self.intent,
            wire,
            &view.reference.execution,
        ))?)
    }
}

/// This stores only the adapter's original receipt. An unwitnessed crash is unknown.
pub(crate) fn accepted(db: &Db, id: &str, expected: &Intent, wire: &str) -> Result<(), TurnError> {
    if wire.len() != 64
        || !wire
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(refused("hook_witness_format"));
    }
    let tx = rusqlite::Transaction::new_unchecked(db.conn(), TransactionBehavior::Immediate)?;
    let (raw, mut rec) = record(db, id)?;
    expected.validate(db, id)?;
    if expected.expected_local_sha256.as_deref() != Some(wire)
        || sha256(&rec.intent)? != sha256(expected)?
        || rec.accepted.as_deref().is_some_and(|old| old != wire)
    {
        return Err(refused("hook_witness_conflict"));
    }
    if rec.accepted.is_some() {
        rec.verified_wire()?;
    }
    rec.receipt_sha256 = Some(rec.seal(wire)?);
    rec.accepted = Some(wire.into());
    if tx.execute(
        "UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND origin_ref=?3 AND (source IS NULL OR source!='kernel')",
        params![id, serde_json::to_string(&rec)?, raw],
    )? != 1
    {
        return Err(refused("hook_attempt_rebound"));
    }
    tx.commit()?;
    reconcile(db, id)
}

pub(crate) fn has_verified_receipt(db: &Db, id: &str) -> bool {
    record(db, id).is_ok_and(|(_, r)| r.verified_wire().is_ok())
}
pub(crate) fn reconcile(db: &Db, id: &str) -> Result<(), TurnError> {
    record(db, id)?.1.intent.verify_span(db)?;
    let tx = rusqlite::Transaction::new_unchecked(db.conn(), TransactionBehavior::Immediate)?;
    let (_, rec) = record(db, id)?;
    let intent = &rec.intent;
    let usage = intent.validate(db, id)?;
    rec.verified_wire()?;
    for view in &intent.views {
        let s = view.verify(db)?;
        if s.env.host.project_id != intent.project || s.env.host.agent_id != intent.agent {
            return Err(refused("hook_receipt_scope_mismatch"));
        }
        let digest = rec.witness(view)?;
        let old:Option<(i64,String)>=tx.query_row("SELECT envelope_id,witness_sha256 FROM hook_skill_delivery_attempts WHERE execution_key=?1 AND usage_row_id=?2",params![s.key,usage],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((envelope, prior)) = old {
            if envelope != intent.envelope || prior != digest {
                return Err(refused("hook_witness_conflict"));
            }
            continue;
        }
        let prior: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM hook_skill_deliveries WHERE execution_key=?1)",
            [&s.key],
            |r| r.get(0),
        )?;
        let new_parent=tx.execute("INSERT INTO hook_skill_deliveries(execution_key,request_id) VALUES(?1,?2) ON CONFLICT(execution_key,request_id) DO NOTHING",params![s.key,intent.envelope])?==1;
        // revision15 (msg_1faac8bd9208): a verified wire receipt attests the
        // freeze — the handed-off bytes are the stored snapshot, so the
        // materializing window closes here regardless of admission timing.
        tx.execute("UPDATE hook_skill_receipts SET freeze_state='frozen' WHERE execution_key=?1 AND freeze_state='materializing'",params![s.key])?;
        tx.execute("INSERT INTO hook_skill_delivery_attempts(execution_key,envelope_id,usage_row_id,witness_sha256) VALUES(?1,?2,?3,?4)",params![s.key,intent.envelope,usage,digest])?;
        if new_parent {
            let kind = if prior {
                "skill_redelivered"
            } else if s.snapshot.mode == SkillMode::Suggest {
                "skill_suggested"
            } else {
                "skill_activated"
            };
            db.append_event(&intent.project,EventKind::System,json!({"kind":kind,"hook":s.matched.key.hook,"event":s.env.event_key(),
                "session_id":s.env.host.session_id,"activation_root_turn_id":intent.root,"child_dispatch_id":s.env.host.child_dispatch_id,
                "skill":s.snapshot.skill,"source":s.snapshot.canonical_source,"digest":s.snapshot.digest,"trust_digest":s.snapshot.trust_digest,
                "request_id":intent.envelope,"attempt_id":id,"execution_key":s.key,"resource_scope":if s.snapshot.mode==SkillMode::Suggest{"metadata"}else{"SKILL.md"}}),Some(&intent.agent),intent.stage.as_deref())?;
        }
    }
    if let Some((claim, first)) = intent.review {
        let phase = if first {
            "dispatch"
        } else {
            "continuation_dispatch"
        };
        let old:Option<String>=tx.query_row("SELECT payload FROM events WHERE project_id=?1 AND kind='system' AND json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.attempt_id')=?2",params![intent.project,id],|r|r.get(0)).optional()?;
        let payload = json!({"kind":"task_closeout_check","phase":phase,"check_event_id":claim,"request_id":intent.envelope,"attempt_id":id,"activation_root_turn_id":intent.root,"turn_id":intent.turn});
        if let Some(old) = old {
            if serde_json::from_str::<serde_json::Value>(&old)? != payload {
                return Err(refused("hook_witness_conflict"));
            }
        } else {
            db.append_event(
                &intent.project,
                EventKind::System,
                payload,
                Some(&intent.agent),
                intent.stage.as_deref(),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}
