//! Room × ContextEpoch lossless in-place session rotation facade (`item:692`, §1.1–§1.6).
use super::*;
use hex_core::SecretRedactor;
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub(in crate::transport::wire) struct ActiveContextEpoch {
    pub context_epoch_id: Option<UuidV7>,
    pub epoch_no: u32,
    pub boundary_seq: u64,
    pub capsule_id: Option<UuidV7>,
    pub inject_memory: bool,
    pub compaction_count: u32,
}

pub(in crate::transport::wire) struct RotateRequest {
    pub command_id: CommandId,
    pub session_id: SessionId,
    pub scope: EpochRotationScope,
    pub inherit_mode: EpochInheritMode,
    pub focus_hint: Option<String>,
    pub trigger_source: EpochTriggerSource,
    pub carry_over_prompt: Option<String>,
}

const DDL: &str = "CREATE TABLE IF NOT EXISTS session_epoch_state(session_id TEXT PRIMARY KEY,room_boundary_seq INTEGER NOT NULL DEFAULT 0,epoch_policy_json TEXT,snoozed_until_pct INTEGER,snoozed_until_turn INTEGER,snoozed_until_compaction INTEGER,last_auto_rotate_turn INTEGER,updated_at_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS epoch_rotations(rotation_id TEXT PRIMARY KEY,session_id TEXT NOT NULL,divider_seq INTEGER NOT NULL,scope_json TEXT NOT NULL,inherit_mode TEXT NOT NULL,trigger_source TEXT NOT NULL,created_at_ms INTEGER NOT NULL,reverted_at_ms INTEGER,UNIQUE(session_id,divider_seq));
CREATE TABLE IF NOT EXISTS bot_context_epochs(context_epoch_id TEXT PRIMARY KEY,session_id TEXT NOT NULL,bot_id TEXT NOT NULL,epoch_no INTEGER NOT NULL CHECK(epoch_no>=1),rotation_id TEXT REFERENCES epoch_rotations(rotation_id),parent_epoch_id TEXT REFERENCES bot_context_epochs(context_epoch_id),boundary_seq INTEGER NOT NULL DEFAULT 0,inherit_mode TEXT NOT NULL,capsule_id TEXT,inject_memory INTEGER NOT NULL DEFAULT 1,status TEXT NOT NULL CHECK(status IN ('active','sealed','reverted')),title TEXT,archived_in_ui INTEGER NOT NULL DEFAULT 0,compaction_count INTEGER NOT NULL DEFAULT 0,created_at_ms INTEGER NOT NULL,UNIQUE(session_id,bot_id,epoch_no));
CREATE UNIQUE INDEX IF NOT EXISTS bot_active_epoch ON bot_context_epochs(session_id,bot_id) WHERE status='active';
CREATE INDEX IF NOT EXISTS bot_epochs_lookup ON bot_context_epochs(session_id,bot_id,epoch_no DESC);
CREATE TABLE IF NOT EXISTS epoch_capsules(
 capsule_id TEXT PRIMARY KEY,session_id TEXT NOT NULL,bot_id TEXT NOT NULL,
 context_epoch_id TEXT NOT NULL REFERENCES bot_context_epochs(context_epoch_id),
 source_through_seq INTEGER NOT NULL,generation_source TEXT NOT NULL,focus_hint TEXT,
 digest_json TEXT NOT NULL,capsule_sha256 TEXT NOT NULL,user_edited INTEGER NOT NULL DEFAULT 0,
 revision INTEGER NOT NULL DEFAULT 1,updated_at_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS epoch_native_bindings(
 context_epoch_id TEXT NOT NULL,session_id TEXT NOT NULL,bot_id TEXT NOT NULL,
 backend_id TEXT NOT NULL,scope_hash TEXT NOT NULL,native_session_id TEXT NOT NULL,
 attempt_id TEXT,watermark INTEGER NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('active','archived')),archived_at_ms INTEGER,
 PRIMARY KEY(context_epoch_id,backend_id));";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(DDL)?;
    Ok(())
}

pub(in crate::transport::wire) fn room_boundary_seq(
    db: &Connection,
    sid: &SessionId,
) -> Result<u64> {
    if !db.table_exists(None, "session_epoch_state")? {
        return Ok(0);
    }
    let q = "SELECT room_boundary_seq FROM session_epoch_state WHERE session_id=?";
    let v = db
        .query_row(q, [sid.as_str()], |r| r.get::<_, i64>(0))
        .optional()?;
    Ok(v.and_then(|n| u64::try_from(n).ok()).unwrap_or(0))
}

pub(in crate::transport::wire) fn active_for_bot(
    db: &Connection,
    sid: &SessionId,
    bot_id: &BotId,
) -> Result<ActiveContextEpoch> {
    let default_ctx = |bseq| ActiveContextEpoch {
        context_epoch_id: None,
        epoch_no: 1,
        boundary_seq: bseq,
        capsule_id: None,
        inject_memory: true,
        compaction_count: 0,
    };
    if !db.table_exists(None, "bot_context_epochs")? {
        return Ok(default_ctx(0));
    }
    let q =
        "SELECT context_epoch_id,epoch_no,boundary_seq,capsule_id,inject_memory,compaction_count
             FROM bot_context_epochs WHERE session_id=?1 AND bot_id=?2 AND status='active'";
    let row: Option<(String, u32, i64, Option<String>, i64, u32)> = db
        .query_row(q, params![sid.as_str(), bot_id.as_str()], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?;
    match row {
        Some((cid, epoch_no, bseq, cap, inj, cc)) => Ok(ActiveContextEpoch {
            context_epoch_id: Some(UuidV7::new(cid)),
            epoch_no,
            boundary_seq: u64::try_from(bseq).map_err(|_| Error::Invalid)?,
            capsule_id: cap.map(UuidV7::new),
            inject_memory: inj != 0,
            compaction_count: cc,
        }),
        None => Ok(default_ctx(room_boundary_seq(db, sid)?)),
    }
}

pub(in crate::transport::wire) fn active_capsule_digest_json(
    db: &Connection,
    cap_id: &UuidV7,
) -> Result<Option<String>> {
    let q = "SELECT digest_json FROM epoch_capsules WHERE capsule_id=?";
    let raw: Option<String> = db
        .query_row(q, [cap_id.as_str()], |r| r.get(0))
        .optional()?;
    if let Some(ref t) = raw {
        SecretRedactor::new()
            .inspect_workspace_source(t)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    }
    Ok(raw)
}

pub(in crate::transport::wire) fn ensure_materialized_active(
    db: &Connection,
    sid: &SessionId,
    bid: &BotId,
    ts: u64,
) -> Result<(UuidV7, u32, u64)> {
    let cur = active_for_bot(db, sid, bid)?;
    if let Some(cid) = cur.context_epoch_id {
        return Ok((cid, cur.epoch_no, cur.boundary_seq));
    }
    let cid = UuidV7::new(fresh());
    let sql = "INSERT INTO bot_context_epochs(context_epoch_id,session_id,bot_id,epoch_no,boundary_seq,inherit_mode,inject_memory,status,compaction_count,created_at_ms) VALUES(?1,?2,?3,1,?4,'handoff_capsule',1,'active',0,?5)";
    db.execute(
        sql,
        params![
            cid.as_str(),
            sid.as_str(),
            bid.as_str(),
            cur.boundary_seq as i64,
            ts as i64
        ],
    )?;
    Ok((cid, 1, cur.boundary_seq))
}

pub(in crate::transport::wire) fn has_in_flight_blocker(
    db: &Connection,
    sid: &SessionId,
    bid: &BotId,
) -> Result<bool> {
    if turns::active(db, sid)?.iter().any(|t| &t.bot_id == bid)
        || crate::platform::probe_cache::has_blocking_pending_native_turn(
            db,
            sid.as_str(),
            bid.as_str(),
        )?
    {
        return Ok(true);
    }
    if let (Ok(su), Ok(bu)) = (
        uuid::Uuid::parse_str(sid.as_str()),
        uuid::Uuid::parse_str(bid.as_str()),
    ) {
        let q = "SELECT EXISTS(SELECT 1 FROM effects e JOIN turns t ON t.id=e.turn_id WHERE e.status='OutcomeUnknown' AND t.session_id=?1 AND t.bot_id=?2)";
        if db.query_row(q, params![su, bu], |r| r.get::<_, bool>(0))? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(in crate::transport::wire) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.local_generation(s)?;
    k.store.db.call(move |db| match q {
        Q::ListContextEpochs {
            session_id,
            include_archived,
        } => epochs_query::list_context_epochs_query(db, &session_id, include_archived),
        Q::GetEpochCapsule {
            session_id,
            capsule_id,
        } => Ok(R::EpochCapsuleDetail {
            capsule: epochs_query::load_epoch_capsule(db, &session_id, &capsule_id)?,
        }),
        Q::GetEpochPolicy { session_id } => {
            if let Some(ref sid) = session_id {
                let _ = SessionSummary::get(db, sid)?;
            }
            let (effective, room_override, global_default) =
                load_epoch_policy_detail(db, session_id.as_ref())?;
            Ok(R::EpochPolicyDetail {
                effective,
                room_override,
                global_default,
            })
        }
        _ => Err(Error::Invalid),
    })
}

pub(in crate::transport::wire) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.local_generation(s)?;
    let ack = match c {
        C::RotateContextEpoch {
            command_id,
            session_id,
            scope,
            inherit_mode,
            focus_hint,
            trigger_source,
            carry_over_prompt,
        } => {
            let req = RotateRequest {
                command_id,
                session_id: session_id.clone(),
                scope,
                inherit_mode,
                focus_hint,
                trigger_source,
                carry_over_prompt,
            };
            let (ack, carry) = rotate_context_epoch(k, req)?;
            if let Some(text) = carry {
                let msg = C::SendMessage {
                    retire_queued_item_id: None,
                    session_id,
                    text,
                    attachments: vec![],
                    attachment_tokens: vec![],
                    mentions: vec![],
                    reply_target: None,
                    reply_to: None,
                    diff_annotations: vec![],
                    override_backend_id: None,
                    override_model_id: None,
                };
                let _ = turns::command(k, s, msg)?;
            }
            ack
        }
        C::UndoEpochRotation {
            command_id,
            session_id,
            rotation_id,
        } => {
            let _ = parse::<hex_core::UuidV7>(command_id.as_str())?;
            k.store.db.write(move |db| {
                epochs_tx::undo_epoch_rotation_tx(db, &session_id, &command_id, &rotation_id)
            })?
        }
        C::UpdateEpochCapsule {
            session_id,
            capsule_id,
            expected_revision,
            digest,
        } => k.store.db.write(move |db| {
            speculative::update_epoch_capsule_tx(
                db,
                &session_id,
                &capsule_id,
                expected_revision,
                digest,
            )
        })?,
        C::SetEpochPolicy { session_id, policy } => {
            valid(policy.is_valid())?;
            k.store
                .db
                .write(move |db| set_epoch_policy_tx(db, session_id, policy))?
        }
        C::ManageContextEpoch {
            session_id,
            context_epoch_id,
            action,
        } => k
            .store
            .db
            .write(move |db| manage_context_epoch_tx(db, &session_id, &context_epoch_id, action))?,
        _ => return Err(Error::Invalid),
    };
    k.changes.notify();
    Ok(ack)
}

// The command carries no original utterance. Only accept the exact latest
// validated proposal from this daemon (the cumulative log is connection-local).
fn confirmed_clean_topic(db: &Connection, req: &RotateRequest) -> Result<bool> {
    if req.trigger_source != EpochTriggerSource::NaturalLanguageRouter
        || !db.table_exists(Some("temp"), "wire_log_cum")?
    {
        return Ok(false);
    }
    let topic = json(&StreamTopic::SessionTimeline {
        session_id: req.session_id.clone(),
    })?;
    let body = db
        .query_row(
            "SELECT body FROM wire_log JOIN temp.wire_log_cum USING(topic,seq)
         WHERE topic=?1 AND seq=(SELECT max(seq) FROM wire_log WHERE topic=?1)",
            [topic],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let Some(StreamPayload::SessionDelta {
        delta:
            StreamDeltaEvent::RotationConfirmSuggested {
                session_id,
                scope,
                inherit_mode: EpochInheritMode::CleanSlate,
                focus_hint: None,
                carry_over_prompt,
                ..
            },
    }) = body.and_then(|b| decode::<StreamPayload>(b).ok())
    else {
        return Ok(false);
    };
    Ok(session_id == req.session_id
        && scope == req.scope
        && carry_over_prompt == req.carry_over_prompt)
}

pub(in crate::transport::wire) fn rotate_context_epoch(
    k: &Kernel,
    mut req: RotateRequest,
) -> Result<(A, Option<String>)> {
    let _ = parse::<hex_core::UuidV7>(req.command_id.as_str())?;
    let red = SecretRedactor::new();
    for (txt, cap) in [
        req.focus_hint
            .as_deref()
            .map(|v| (v, MAX_EPOCH_FOCUS_HINT_BYTES)),
        req.carry_over_prompt
            .as_deref()
            .map(|v| (v, MAX_EPOCH_CARRY_OVER_PROMPT_BYTES)),
    ]
    .into_iter()
    .flatten()
    {
        valid(txt.len() <= cap)?;
        red.inspect_workspace_source(txt)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    }
    if req.trigger_source == EpochTriggerSource::AgentTool {
        req.carry_over_prompt = None;
    }
    if req.inherit_mode == EpochInheritMode::CleanSlate {
        req.focus_hint = None;
    }
    let (cmd_r, sid_r, scope_r, hint_r, prov) = (
        req.command_id.clone(),
        req.session_id.clone(),
        req.scope.clone(),
        req.focus_hint.clone(),
        k.providers.clone(),
    );
    let prepared = k.store.db.call(move |db| {
        let s = epochs_tx::require_writable_session(db, &sid_r)?;
        if let Some(ack) = epochs_tx::load_epoch_idem(db, &sid_r, &cmd_r, "rotate")? {
            return Ok(Err(ack));
        }
        let targets = resolve_targets(db, &s, &scope_r)?;
        for b in &targets {
            if has_in_flight_blocker(db, &sid_r, b)? {
                return Err(Error::Rpc(ErrorCode::UnknownSideEffectInFlight));
            }
        }
        let mut drafts = Vec::new();
        if req.inherit_mode == EpochInheritMode::HandoffCapsule {
            let wg = speculative::workspace_generation(db, &s)?;
            for b in &targets {
                let d =
                    speculative::prepare_epoch_capsule(db, &s, b, wg, hint_r.as_deref(), &prov)?;
                drafts.push((b.clone(), d));
            }
        }
        Ok(Ok((targets, drafts)))
    })?;
    let Ok((targets, drafts)) = prepared else {
        return Ok((prepared.err().ok_or(Error::Invalid)?, None));
    };
    let mut caps = Vec::with_capacity(drafts.len());
    for (b, d) in drafts {
        let (src, dig) = speculative::materialize_epoch_capsule(k, d, req.focus_hint.as_deref())?;
        caps.push((b, src, dig));
    }
    k.store.db.write(move |db| {
        if req.inherit_mode == EpochInheritMode::CleanSlate
            && req.carry_over_prompt.is_some()
            && !confirmed_clean_topic(db, &req)?
        {
            req.carry_over_prompt = None;
        }
        let (ack, replayed) = epochs_tx::commit_epoch_rotation_tx(
            db,
            epochs_tx::CommitRotationInput {
                command_id: &req.command_id,
                session_id: &req.session_id,
                targets: &targets,
                scope: &req.scope,
                inherit_mode: req.inherit_mode,
                focus_hint: req.focus_hint.as_deref(),
                trigger_source: req.trigger_source,
                capsules: &caps,
            },
        )?;
        Ok((
            ack,
            req.carry_over_prompt
                .filter(|s| !replayed && !s.trim().is_empty()),
        ))
    })
}

fn resolve_targets(
    db: &Connection,
    s: &SessionSummary,
    scope: &EpochRotationScope,
) -> Result<Vec<BotId>> {
    let all = members(db, s)?;
    match scope {
        EpochRotationScope::WholeRoom => Ok(all),
        EpochRotationScope::SingleBot { bot_id } => {
            valid(all.contains(bot_id))?;
            Ok(vec![bot_id.clone()])
        }
        EpochRotationScope::SelectedBots { bot_ids } => {
            let mut seen = HashSet::new();
            valid(
                !bot_ids.is_empty()
                    && bot_ids.len() <= MAX_EPOCH_SELECTED_BOTS
                    && bot_ids
                        .iter()
                        .all(|b| all.contains(b) && seen.insert(b.as_str())),
            )?;
            Ok(bot_ids.clone())
        }
    }
}
