//! ContextEpoch SQLite write transactions, `command_id` idempotency, and native binding archival
//! (`item:692`, §1.1–§1.6, `INV-V38-D01/D03/D04`).
use super::*;
use epochs_query::{count_user_turns_since, has_messages_after_divider, load_epoch_summary};
use hex_core::sha256;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const IDEM_KIND: &str = "EpochCommandIdem";

#[derive(Serialize, Deserialize)]
struct EpochCommandIdemRecord {
    op: String,
    ack: A,
}

pub(super) struct CommitRotationInput<'a> {
    pub command_id: &'a CommandId,
    pub session_id: &'a SessionId,
    pub targets: &'a [BotId],
    pub scope: &'a EpochRotationScope,
    pub inherit_mode: EpochInheritMode,
    pub focus_hint: Option<&'a str>,
    pub trigger_source: EpochTriggerSource,
    pub capsules: &'a [(BotId, CapsuleGenerationSource, EpochCapsuleDigest)],
}

pub(super) fn load_epoch_idem(
    db: &Connection,
    sid: &SessionId,
    cmd_id: &CommandId,
    expected_op: &str,
) -> Result<Option<A>> {
    let key = format!("{}/{}", sid.as_str(), cmd_id.as_str());
    let q = "SELECT body FROM wire_records WHERE kind=?1 AND id=?2";
    let Some(body): Option<String> = db
        .query_row(q, params![IDEM_KIND, key], |r| r.get(0))
        .optional()?
    else {
        return Ok(None);
    };
    let rec: EpochCommandIdemRecord = decode(body)?;
    if rec.op != expected_op {
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    Ok(Some(rec.ack))
}

fn save_epoch_idem(
    db: &Connection,
    sid: &SessionId,
    cmd_id: &CommandId,
    op: &str,
    ack: &A,
) -> Result<()> {
    let key = format!("{}/{}", sid.as_str(), cmd_id.as_str());
    let body = json(&EpochCommandIdemRecord {
        op: op.to_owned(),
        ack: ack.clone(),
    })?;
    db.execute(
        "INSERT OR REPLACE INTO wire_records(kind,id,body) VALUES(?1,?2,?3)",
        params![IDEM_KIND, key, body],
    )?;
    Ok(())
}

pub(super) fn require_writable_session(db: &Connection, sid: &SessionId) -> Result<SessionSummary> {
    let s = SessionSummary::get(db, sid)?;
    require(!s.archived)?;
    writable(db, sid)?;
    Ok(s)
}

fn archive_epoch_native_bindings(
    db: &Connection,
    parent_cid: &UuidV7,
    sid: &SessionId,
    bid: &BotId,
    ts: u64,
) -> Result<()> {
    let mut q = db.prepare("SELECT backend,scope,native_id,watermark FROM native_turns WHERE session=?1 AND subject=?2 AND native_id IS NOT NULL")?;
    let rows = q
        .query_map(params![sid.as_str(), bid.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ins = "INSERT OR REPLACE INTO epoch_native_bindings(context_epoch_id,session_id,bot_id,backend_id,scope_hash,native_session_id,watermark,status,archived_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,'archived',?8)";
    for (be, sh, nid, wm) in rows {
        let p = params![
            parent_cid.as_str(),
            sid.as_str(),
            bid.as_str(),
            be,
            sh,
            nid,
            wm,
            ts as i64
        ];
        db.execute(ins, p)?;
    }
    db.execute(
        "UPDATE native_turns SET native_id=NULL WHERE session=?1 AND subject=?2",
        params![sid.as_str(), bid.as_str()],
    )?;
    Ok(())
}

fn restore_epoch_native_bindings(
    db: &Connection,
    parent_cid: &str,
    sid: &SessionId,
    bid: &str,
) -> Result<bool> {
    let mut q = db.prepare("SELECT backend_id,scope_hash,native_session_id,watermark FROM epoch_native_bindings WHERE context_epoch_id=?1 AND session_id=?2 AND bot_id=?3 AND status='archived'")?;
    let rows = q
        .query_map(params![parent_cid, sid.as_str(), bid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let any = !rows.is_empty();
    for (be, sh, nid, wm) in rows {
        let upd = "UPDATE native_turns SET scope=?1,native_id=?2,watermark=?3,pending=0 WHERE session=?4 AND subject=?5 AND backend=?6";
        if db.execute(upd, params![sh, nid, wm, sid.as_str(), bid, be])? == 0 {
            let ins = "INSERT INTO native_turns(session,subject,backend,scope,native_id,watermark,request,pending) VALUES(?1,?2,?3,?4,?5,?6,?7,0)";
            db.execute(ins, params![sid.as_str(), bid, be, sh, nid, wm, fresh()])?;
        }
        db.execute("UPDATE epoch_native_bindings SET status='active',archived_at_ms=NULL WHERE context_epoch_id=?1 AND backend_id=?2", params![parent_cid, be])?;
    }
    Ok(any)
}

const fn mode_str(m: EpochInheritMode) -> &'static str {
    match m {
        EpochInheritMode::HandoffCapsule => "handoff_capsule",
        EpochInheritMode::MemoryOnly => "memory_only",
        EpochInheritMode::CleanSlate => "clean_slate",
    }
}

const fn trig_str(t: EpochTriggerSource) -> &'static str {
    match t {
        EpochTriggerSource::ManualUi => "manual_ui",
        EpochTriggerSource::SlashCommand => "slash_cmd",
        EpochTriggerSource::NaturalLanguageRouter => "nl_router",
        EpochTriggerSource::AgentTool => "agent_tool",
        EpochTriggerSource::AutoPolicy => "auto_policy",
    }
}

const fn cap_str(s: CapsuleGenerationSource) -> &'static str {
    match s {
        CapsuleGenerationSource::SpeculativeReuse => "speculative_reuse",
        CapsuleGenerationSource::SemanticAi => "semantic_ai",
        CapsuleGenerationSource::OfflineDeterministic => "offline_deterministic",
    }
}

pub(super) fn commit_epoch_rotation_tx(
    db: &Connection,
    inp: CommitRotationInput<'_>,
) -> Result<(A, bool)> {
    use turns::outbox::{self, EnqueueJob, OutboxLane};
    let sid = inp.session_id;
    let mut s = require_writable_session(db, sid)?;
    if let Some(ack) = load_epoch_idem(db, sid, inp.command_id, "rotate")? {
        return Ok((ack, true));
    }
    for b in inp.targets {
        if epochs::has_in_flight_blocker(db, sid, b)? {
            return Err(Error::Rpc(ErrorCode::UnknownSideEffectInFlight));
        }
    }
    let ts = now()?.get();
    // This transaction is where scope and the complete target set are both available.
    // Bind the same room objective and evidence to every member and to the divider.
    let shared;
    let capsules = if matches!(inp.scope, EpochRotationScope::WholeRoom)
        && inp.inherit_mode == EpochInheritMode::HandoffCapsule
        && matches!(s.target, SessionTarget::GroupChat { .. })
    {
        let mut room = speculative::room_digest(db, &s, inp.focus_hint)?;
        let answers = room.architecture_decisions.clone();
        let mut source = CapsuleGenerationSource::OfflineDeterministic;
        if let Some((_, _, semantic)) = inp.capsules.iter().find(|(_, src, d)| {
            *src == CapsuleGenerationSource::SemanticAi
                && !d.goal.trim().is_empty()
                && speculative::inspect_capsule_digest(d).is_ok()
        }) {
            let latest = room.goal;
            room = semantic.clone();
            room.goal = latest;
            source = CapsuleGenerationSource::SemanticAi;
        }
        for (_, _, digest) in inp.capsules {
            for (out, items) in [
                (
                    &mut room.architecture_decisions,
                    &digest.architecture_decisions,
                ),
                (&mut room.touched_files, &digest.touched_files),
                (&mut room.verified_tests, &digest.verified_tests),
                (&mut room.open_issues, &digest.open_issues),
            ] {
                for item in items {
                    if out.len() < 4 && !out.contains(item) {
                        out.push(item.clone());
                    }
                }
            }
        }
        speculative::merge_wizard_decisions(&mut room.architecture_decisions, &answers);
        speculative::inspect_capsule_digest(&room)?;
        shared = inp
            .targets
            .iter()
            .map(|b| (b.clone(), source, room.clone()))
            .collect::<Vec<_>>();
        &shared[..]
    } else {
        inp.capsules
    };
    let tok_before = usage(db, sid).ok().map(|u| u.used_tokens);
    let tok_after = estimate_post_rotation_tokens(db, &s, inp.targets, inp.inherit_mode, capsules);
    let rot_id = UuidV7::new(fresh());
    let mut parents = Vec::with_capacity(inp.targets.len());
    let mut max_no = 2u32;
    for b in inp.targets {
        let (pid, _, _) = epochs::ensure_materialized_active(db, sid, b, s.created_at_ms.get())?;
        let next_no: u32 = db.query_row("SELECT COALESCE(MAX(epoch_no),0)+1 FROM bot_context_epochs WHERE session_id=?1 AND bot_id=?2", params![sid.as_str(), b.as_str()], |r| r.get(0))?;
        max_no = max_no.max(next_no);
        parents.push((b.clone(), pid, next_no));
    }
    let first_cap =
        (inp.inherit_mode == EpochInheritMode::HandoffCapsule).then(|| UuidV7::new(fresh()));
    let divider_seq = sessions::append(
        db,
        &mut s,
        TimelineEntryKind::ContextEpochDivider {
            rotation_id: rot_id.as_str().to_owned(),
            scope: inp.scope.clone(),
            inherit_mode: inp.inherit_mode,
            epoch_no: max_no,
            capsule_id: first_cap.as_ref().map(|c| c.as_str().to_owned()),
            tokens_before: tok_before,
            tokens_after: tok_after,
            measurement_source: "host_estimate".into(),
            trigger_source: inp.trigger_source,
            undo_state: EpochUndoState::Available,
        },
    )?;
    db.execute(
        "INSERT INTO epoch_rotations(rotation_id,session_id,divider_seq,scope_json,inherit_mode,trigger_source,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![rot_id.as_str(), sid.as_str(), divider_seq.get() as i64, json(inp.scope)?, mode_str(inp.inherit_mode), trig_str(inp.trigger_source), ts as i64],
    )?;
    let mut active_epochs = Vec::with_capacity(parents.len());
    for (idx, (b, pid, next_no)) in parents.iter().enumerate() {
        db.execute(
            "UPDATE bot_context_epochs SET status='sealed' WHERE context_epoch_id=?",
            [pid.as_str()],
        )?;
        archive_epoch_native_bindings(db, pid, sid, b, ts)?;
        let new_cid = UuidV7::new(fresh());
        let cap_id = (inp.inherit_mode == EpochInheritMode::HandoffCapsule).then(|| {
            if idx == 0 {
                first_cap.clone().unwrap_or_else(|| UuidV7::new(fresh()))
            } else {
                UuidV7::new(fresh())
            }
        });
        let title = inp
            .focus_hint
            .map(|h| h.chars().take(64).collect::<String>());
        let ins_ep = "INSERT INTO bot_context_epochs(context_epoch_id,session_id,bot_id,epoch_no,rotation_id,parent_epoch_id,boundary_seq,inherit_mode,capsule_id,inject_memory,status,title,archived_in_ui,compaction_count,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'active',?11,0,0,?12)";
        db.execute(
            ins_ep,
            params![
                new_cid.as_str(),
                sid.as_str(),
                b.as_str(),
                *next_no,
                rot_id.as_str(),
                pid.as_str(),
                divider_seq.get() as i64,
                mode_str(inp.inherit_mode),
                cap_id.as_ref().map(UuidV7::as_str),
                i64::from(inp.inherit_mode != EpochInheritMode::CleanSlate),
                title.as_deref(),
                ts as i64
            ],
        )?;
        if let Some(ref cid) = cap_id {
            let (src, dig) = capsules
                .iter()
                .find(|(x, _, _)| x == b)
                .map(|(_, sc, d)| (*sc, d.clone()))
                .unwrap_or((
                    CapsuleGenerationSource::OfflineDeterministic,
                    EpochCapsuleDigest::default(),
                ));
            let dj = json(&dig)?;
            let ins_cap = "INSERT INTO epoch_capsules(capsule_id,session_id,bot_id,context_epoch_id,source_through_seq,generation_source,focus_hint,digest_json,capsule_sha256,user_edited,revision,updated_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,0,1,?10)";
            db.execute(
                ins_cap,
                params![
                    cid.as_str(),
                    sid.as_str(),
                    b.as_str(),
                    new_cid.as_str(),
                    divider_seq.get().saturating_sub(1) as i64,
                    cap_str(src),
                    inp.focus_hint,
                    dj,
                    sha256(dj.as_bytes()).to_hex(),
                    ts as i64
                ],
            )?;
        }
        speculative::delete_bot_row(db, sid, b)?;
        active_epochs.push(load_epoch_summary(db, &new_cid)?);
    }
    let auto_t = (inp.trigger_source == EpochTriggerSource::AutoPolicy)
        .then(|| count_user_turns_since(db, sid, 0).unwrap_or(0) as i64);
    let room_b =
        matches!(inp.scope, EpochRotationScope::WholeRoom).then_some(divider_seq.get() as i64);
    let upd_st = "INSERT INTO session_epoch_state(session_id,room_boundary_seq,snoozed_until_pct,snoozed_until_turn,snoozed_until_compaction,last_auto_rotate_turn,updated_at_ms) VALUES(?1,COALESCE(?2,0),NULL,NULL,NULL,?3,?4) ON CONFLICT(session_id) DO UPDATE SET room_boundary_seq=COALESCE(?2,session_epoch_state.room_boundary_seq),snoozed_until_pct=NULL,snoozed_until_turn=NULL,snoozed_until_compaction=NULL,last_auto_rotate_turn=COALESCE(?3,session_epoch_state.last_auto_rotate_turn),updated_at_ms=?4";
    db.execute(upd_st, params![sid.as_str(), room_b, auto_t, ts as i64])?;
    if matches!(
        inp.inherit_mode,
        EpochInheritMode::HandoffCapsule | EpochInheritMode::MemoryOnly
    ) {
        let payload = serde_json::json!({"op":"pre_rotation_memory_flush","session_id":sid,"rotation_id":rot_id}).to_string();
        let dedupe = format!("epoch_flush:{}:{}", sid.as_str(), rot_id.as_str());
        let _ = outbox::enqueue(
            db,
            EnqueueJob {
                lane: OutboxLane::Background,
                session_id: Some(sid.as_str()),
                dedupe_key: Some(&dedupe),
                payload_json: &payload,
                priority: -20,
                max_attempts: Some(1),
                now_ms: ts,
            },
        );
    }
    let tok_final = usage(db, sid).ok().map(|u| u.used_tokens).or(tok_after);
    let (sid_e, rot_e) = (sid.clone(), rot_id.clone());
    emit_epoch_stream_delta(db, sid, |seq| StreamDeltaEvent::ContextEpochRotated {
        session_id: sid_e,
        rotation_id: rot_e,
        divider_seq,
        seq,
    })?;
    let ack = A::ContextEpochRotated {
        rotation_id: rot_id,
        session_id: sid.clone(),
        divider_seq,
        active_epochs,
        tokens_before: tok_before,
        tokens_after: tok_final,
    };
    save_epoch_idem(db, sid, inp.command_id, "rotate", &ack)?;
    Ok((ack, false))
}

fn emit_epoch_stream_delta(
    db: &Connection,
    sid: &SessionId,
    delta: impl FnOnce(SafeU64) -> StreamDeltaEvent,
) -> Result<()> {
    let topic = StreamTopic::SessionTimeline {
        session_id: sid.clone(),
    };
    streams::emit(db, &topic, |seq| StreamPayload::SessionDelta {
        delta: delta(seq),
    })?;
    Ok(())
}

pub(super) fn undo_epoch_rotation_tx(
    db: &Connection,
    sid: &SessionId,
    cmd_id: &CommandId,
    rot_id: &UuidV7,
) -> Result<A> {
    let _ = require_writable_session(db, sid)?;
    if let Some(ack) = load_epoch_idem(db, sid, cmd_id, "undo")? {
        return Ok(ack);
    }
    let q_rot = "SELECT divider_seq,scope_json FROM epoch_rotations WHERE rotation_id=?1 AND session_id=?2 AND reverted_at_ms IS NULL";
    let (dseq, sraw): (i64, String) = db
        .query_row(q_rot, params![rot_id.as_str(), sid.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or(Error::Stale)?;
    let scope: EpochRotationScope = decode(sraw)?;
    let mut q = db.prepare("SELECT context_epoch_id,bot_id,parent_epoch_id FROM bot_context_epochs WHERE rotation_id=?1 AND session_id=?2 AND status='active'")?;
    let rows = q
        .query_map(params![rot_id.as_str(), sid.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    require(!rows.is_empty())?;
    let tset: HashSet<String> = rows.iter().map(|(_, b, _)| b.clone()).collect();
    if has_messages_after_divider(db, sid, dseq as u64, &scope, &tset)? {
        return Err(Error::Protocol(Box::new(ProtocolError::new(
            ErrorCode::Conflict,
            "UnavailableHasNewMessages: new messages exist after rotation; use ForkSession or edit the capsule.",
        ))));
    }
    let ts = now()?.get();
    let mut restored = Vec::with_capacity(rows.len());
    let mut native_ok = false;
    for (ncid, bid, popt) in rows {
        let pid = popt.ok_or(Error::Stale)?;
        db.execute(
            "UPDATE bot_context_epochs SET status='reverted' WHERE context_epoch_id=?",
            [&ncid],
        )?;
        db.execute(
            "UPDATE bot_context_epochs SET status='active' WHERE context_epoch_id=?",
            [&pid],
        )?;
        native_ok |= restore_epoch_native_bindings(db, &pid, sid, &bid)?;
        restored.push(load_epoch_summary(db, &UuidV7::new(pid))?);
    }
    db.execute(
        "UPDATE epoch_rotations SET reverted_at_ms=?1 WHERE rotation_id=?2",
        params![ts as i64, rot_id.as_str()],
    )?;
    if matches!(scope, EpochRotationScope::WholeRoom) {
        let prev: i64 = db.query_row("SELECT COALESCE(MAX(divider_seq),0) FROM epoch_rotations WHERE session_id=?1 AND reverted_at_ms IS NULL AND json_extract(scope_json,'$.kind')='whole_room'", [sid.as_str()], |r| r.get(0))?;
        db.execute("UPDATE session_epoch_state SET room_boundary_seq=?1,updated_at_ms=?2 WHERE session_id=?3", params![prev, ts as i64, sid.as_str()])?;
    }
    let (sid_e, rot_e) = (sid.clone(), rot_id.clone());
    emit_epoch_stream_delta(db, sid, |seq| StreamDeltaEvent::ContextEpochReverted {
        session_id: sid_e,
        rotation_id: rot_e,
        seq,
    })?;
    let ack = A::ContextEpochReverted {
        session_id: sid.clone(),
        rotation_id: rot_id.clone(),
        restored_epochs: restored,
        native_resume_status: if native_ok { "restored" } else { "none" }.into(),
    };
    save_epoch_idem(db, sid, cmd_id, "undo", &ack)?;
    Ok(ack)
}

#[test]
fn v44_epoch_one_retains_session_time_before_and_after_compaction() -> Result<()> {
    let dir = tempfile::tempdir_in("/private/tmp")?;
    let store = crate::store::Store::open(dir.path())?;
    store.db.write(|db|{
        let bot=Bot::all(db)?.pop().ok_or(Error::Invalid)?.bot_id;
        for compact_first in [true,false]{
            let mut s=sessions::create(db,SessionTarget::DirectBot{bot_id:bot.clone()},WorkspaceScope::Unbound,None)?;
            // A historical timestamp makes this independent of the host clock's resolution.
            s.created_at_ms=SafeU64::from_u32(1234);
            s.save(db)?;
            let created=|number:u32|->Result<i64>{
                Ok(db.query_row("SELECT created_at_ms FROM bot_context_epochs WHERE session_id=? AND bot_id=? AND epoch_no=?",
                    params![s.session_id.as_str(),bot.as_str(),number],|r|r.get(0))?)
            };
            if compact_first{
                record_compaction_commit(db,&s,&bot,0)?;
                assert_eq!(created(1)?,1234);
            }
            let input=CommitRotationInput{
                command_id:&CommandId::new(fresh()),session_id:&s.session_id,
                targets:std::slice::from_ref(&bot),scope:&EpochRotationScope::SingleBot{bot_id:bot.clone()},
                inherit_mode:EpochInheritMode::MemoryOnly,focus_hint:None,trigger_source:EpochTriggerSource::ManualUi,capsules:&[]
            };
            commit_epoch_rotation_tx(db,input)?;
            let rotated=created(2)?;
            assert!(rotated>1234);
            let updated=SessionSummary::get(db,&s.session_id)?;
            record_compaction_commit(db,&updated,&bot,0)?;
            assert_eq!((created(1)?,created(2)?),(1234,rotated));
        }
        Ok(())
    })
}
