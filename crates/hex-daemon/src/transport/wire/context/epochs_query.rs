//! Read-only ContextEpoch queries, `<= 48 KiB` payload trimming, and dynamic `LoadSession`
//! divider `undo_state` projection (`item:692`, §1.2, `INV-V38-D01/D04`).
use super::*;
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

pub(super) fn has_messages_after_divider(
    db: &Connection,
    sid: &SessionId,
    divider_seq: u64,
    scope: &EpochRotationScope,
    target_bots: &HashSet<String>,
) -> Result<bool> {
    let mut q = db.prepare(
        "SELECT t.body,r.body FROM wire_timeline t LEFT JOIN wire_records r
         ON r.kind=?1 AND r.id=t.session || '/' || t.seq
         WHERE t.session=?2 AND t.seq>?3 ORDER BY t.seq ASC",
    )?;
    for row in q.query_map(
        params![
            routing::GroupDelivery::NAME,
            sid.as_str(),
            divider_seq as i64
        ],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )? {
        let (body, del) = row?;
        match decode::<TimelineEntry>(body)?.kind {
            TimelineEntryKind::AssistantMessage { bot_id, .. }
                if matches!(scope, EpochRotationScope::WholeRoom)
                    || target_bots.contains(bot_id.as_str()) =>
            {
                return Ok(true);
            }
            TimelineEntryKind::SystemNotice {
                code: None,
                severity: NoticeSeverity::Info,
                message,
            } if speculative::wizard_notice_id(&message).is_some() => {
                if matches!(scope, EpochRotationScope::WholeRoom)
                    || del
                        .map(decode::<routing::GroupDelivery>)
                        .transpose()?
                        .is_none_or(|d| d.bots.iter().any(|b| target_bots.contains(b.as_str())))
                {
                    return Ok(true);
                }
            }
            TimelineEntryKind::UserMessage { mentions, .. } => {
                if matches!(scope, EpochRotationScope::WholeRoom) {
                    return Ok(true);
                }
                let delivered = del
                    .map(decode::<routing::GroupDelivery>)
                    .transpose()?
                    .map(|d| d.bots);
                let hit = match delivered {
                    Some(bs) => bs.iter().any(|b| target_bots.contains(b.as_str())),
                    None => {
                        mentions.is_empty()
                            || mentions.iter().any(|b| target_bots.contains(b.as_str()))
                    }
                };
                if hit {
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

pub(super) fn count_user_turns_since(
    db: &Connection,
    sid: &SessionId,
    after_seq: u64,
) -> Result<u64> {
    let mut rows = db.prepare(
        "SELECT json_extract(body,'$.kind.text'),json_array_length(body,'$.kind.attachments') FROM wire_timeline
         WHERE session=?1 AND seq>?2 AND json_extract(body,'$.kind.kind')='user_message'",
    )?;
    let mut count = 0;
    for row in rows.query_map(params![sid.as_str(), after_seq as i64], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })? {
        let (text, count_attached) = row?;
        if !speculative::is_synthetic_wizard_continuation(&text, count_attached != 0) {
            count += 1;
        }
    }
    Ok(count)
}

pub(super) fn load_epoch_summary(db: &Connection, cid: &UuidV7) -> Result<BotContextEpochSummary> {
    let q = "SELECT context_epoch_id,session_id,bot_id,epoch_no,rotation_id,parent_epoch_id,
             boundary_seq,inherit_mode,capsule_id,inject_memory,status,title,archived_in_ui,
             compaction_count,created_at_ms
             FROM bot_context_epochs WHERE context_epoch_id=?";
    db.query_row(q, [cid.as_str()], |r| {
        let status = match r.get::<_, String>(10)?.as_str() {
            "sealed" => ContextEpochStatus::Sealed,
            "reverted" => ContextEpochStatus::Reverted,
            _ => ContextEpochStatus::Active,
        };
        let inherit_mode = match r.get::<_, String>(7)?.as_str() {
            "memory_only" => EpochInheritMode::MemoryOnly,
            "clean_slate" => EpochInheritMode::CleanSlate,
            _ => EpochInheritMode::HandoffCapsule,
        };
        Ok(BotContextEpochSummary {
            context_epoch_id: UuidV7::new(r.get::<_, String>(0)?),
            session_id: SessionId::new(r.get::<_, String>(1)?),
            bot_id: BotId::new(r.get::<_, String>(2)?),
            epoch_no: r.get(3)?,
            rotation_id: r.get::<_, Option<String>>(4)?.map(UuidV7::new),
            parent_context_epoch_id: r.get::<_, Option<String>>(5)?.map(UuidV7::new),
            boundary_seq: SafeU64::new(r.get::<_, i64>(6)?.max(0) as u64).unwrap_or(SafeU64::ZERO),
            inherit_mode,
            capsule_id: r.get::<_, Option<String>>(8)?.map(UuidV7::new),
            inject_memory: r.get::<_, i64>(9)? != 0,
            status,
            title: r.get(11)?,
            archived_in_ui: r.get::<_, i64>(12)? != 0,
            compaction_count: r.get(13)?,
            created_at_ms: SafeU64::new(r.get::<_, i64>(14)?.max(0) as u64)
                .unwrap_or(SafeU64::ZERO),
        })
    })
    .optional()?
    .ok_or(Error::Rpc(ErrorCode::NotFound))
}

pub(super) fn load_epoch_capsule(
    db: &Connection,
    sid: &SessionId,
    cap_id: &UuidV7,
) -> Result<EpochCapsuleView> {
    let q = "SELECT capsule_id,session_id,bot_id,context_epoch_id,source_through_seq,
             generation_source,focus_hint,digest_json,capsule_sha256,user_edited,revision,
             updated_at_ms
             FROM epoch_capsules WHERE capsule_id=?1 AND session_id=?2";
    let (v, raw) = db
        .query_row(q, params![cap_id.as_str(), sid.as_str()], |r| {
            let gs = match r.get::<_, String>(5)?.as_str() {
                "speculative_reuse" | "shadow_precompact" => {
                    CapsuleGenerationSource::SpeculativeReuse
                }
                "semantic_ai" => CapsuleGenerationSource::SemanticAi,
                _ => CapsuleGenerationSource::OfflineDeterministic,
            };
            Ok((
                EpochCapsuleView {
                    capsule_id: UuidV7::new(r.get::<_, String>(0)?),
                    session_id: SessionId::new(r.get::<_, String>(1)?),
                    bot_id: BotId::new(r.get::<_, String>(2)?),
                    context_epoch_id: UuidV7::new(r.get::<_, String>(3)?),
                    source_through_seq: SafeU64::new(r.get::<_, i64>(4)?.max(0) as u64)
                        .unwrap_or(SafeU64::ZERO),
                    generation_source: gs,
                    focus_hint: r.get(6)?,
                    digest: EpochCapsuleDigest::default(),
                    capsule_sha256: Sha256Hex::new(r.get::<_, String>(8)?),
                    user_edited: r.get::<_, i64>(9)? != 0,
                    revision: SafeU64::new(r.get::<_, i64>(10)?.max(1) as u64)
                        .unwrap_or(SafeU64::from_u32(1)),
                    updated_at_ms: SafeU64::new(r.get::<_, i64>(11)?.max(0) as u64)
                        .unwrap_or(SafeU64::ZERO),
                },
                r.get::<_, String>(7)?,
            ))
        })
        .optional()?
        .ok_or(Error::Rpc(ErrorCode::NotFound))?;
    Ok(EpochCapsuleView {
        digest: decode(raw)?,
        ..v
    })
}

/// Dynamically projects `ContextEpochDivider.undo_state` during `LoadSession` without ever
/// mutating append-only `wire_timeline` rows (`INV-V38-D01/D04`).
pub(in crate::transport::wire) fn project_divider_undo_state(
    db: &Connection,
    sid: &SessionId,
    rotation_id: &str,
) -> Result<EpochUndoState> {
    if !db.table_exists(None, "epoch_rotations")? {
        return Ok(EpochUndoState::Available);
    }
    let row = db
        .query_row(
            "SELECT divider_seq,scope_json,reverted_at_ms FROM epoch_rotations
             WHERE rotation_id=?1 AND session_id=?2",
            params![rotation_id, sid.as_str()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((dseq, sraw, reverted)) = row else {
        return Ok(EpochUndoState::Available);
    };
    if reverted.is_some() {
        return Ok(EpochUndoState::Reverted);
    }
    let scope: EpochRotationScope = decode(sraw)?;
    let mut stmt =
        db.prepare("SELECT bot_id FROM bot_context_epochs WHERE rotation_id=?1 AND session_id=?2")?;
    let tset: HashSet<String> = stmt
        .query_map(params![rotation_id, sid.as_str()], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    if has_messages_after_divider(db, sid, dseq.max(0) as u64, &scope, &tset)? {
        Ok(EpochUndoState::UnavailableHasNewMessages)
    } else {
        Ok(EpochUndoState::Available)
    }
}

/// Returns active and historical context epochs capped strictly at `MAX_EPOCH_RESPONSE_PAYLOAD_BYTES`
/// (`48 KiB`), prioritizing active segments before newest historical entries.
pub(super) fn list_context_epochs_query(
    db: &Connection,
    sid: &SessionId,
    include_archived: bool,
) -> Result<R> {
    let s = SessionSummary::get(db, sid)?;
    let mut q = db.prepare(
        "SELECT context_epoch_id FROM bot_context_epochs
         WHERE session_id=?1 AND (?2=1 OR archived_in_ui=0)
         ORDER BY CASE WHEN status='active' THEN 0 ELSE 1 END,
                  epoch_no DESC, created_at_ms DESC",
    )?;
    let ids = q
        .query_map(params![sid.as_str(), i64::from(include_archived)], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut active_items = Vec::new();
    let mut history_items = Vec::new();
    for cid in ids {
        let item = load_epoch_summary(db, &UuidV7::new(cid))?;
        if item.status == ContextEpochStatus::Active {
            active_items.push(item);
        } else {
            history_items.push(item);
        }
    }
    let mut member_usage = Vec::new();
    for bid in members(db, &s)? {
        let act = epochs::active_for_bot(db, sid, &bid)?;
        if act.context_epoch_id.is_none() {
            active_items.push(BotContextEpochSummary {
                context_epoch_id: UuidV7::new(fresh()),
                session_id: sid.clone(),
                bot_id: bid.clone(),
                epoch_no: act.epoch_no,
                rotation_id: None,
                parent_context_epoch_id: None,
                boundary_seq: safe(act.boundary_seq)?,
                inherit_mode: EpochInheritMode::HandoffCapsule,
                capsule_id: None,
                inject_memory: act.inject_memory,
                status: ContextEpochStatus::Active,
                title: None,
                archived_in_ui: false,
                compaction_count: act.compaction_count,
                created_at_ms: s.created_at_ms,
            });
        }
        let rows = cache::read_visible_l2(db, &s, &bid, act.boundary_seq, s.last_seq.get())?;
        let used: u64 = rows.iter().map(|r| r.text.len().div_ceil(4) as u64).sum();
        let win = Bot::get(db, &bid)
            .ok()
            .and_then(|b| selected(db, &s, &b).ok())
            .and_then(|sl| window(db, &sl.backend_id, &sl.model_id).ok())
            .unwrap_or(HOST_BUDGET);
        member_usage.push(BotContextUsageEntry {
            bot_id: bid,
            context_epoch_id: act.context_epoch_id,
            epoch_no: act.epoch_no,
            used_tokens: safe(used)?,
            window_tokens: safe(u64::from(win))?,
            used_pct: (used.saturating_mul(100) / u64::from(win.max(1))).min(100) as u8,
            turns_in_context_epoch: count_user_turns_since(db, sid, act.boundary_seq)? as u32,
            measurement_source: "host_estimate".into(),
            compaction_count: act.compaction_count,
        });
    }
    let room_bseq = safe(epochs::room_boundary_seq(db, sid)?)?;
    let mut resp = R::ContextEpochList {
        session_id: sid.clone(),
        room_boundary_seq: room_bseq,
        epochs: Vec::new(),
        member_usage,
    };
    let mut cur_bytes = json(&resp)?.len();
    for item in active_items.into_iter().chain(history_items) {
        let item_bytes = json(&item)?.len() + 1;
        if cur_bytes + item_bytes > MAX_EPOCH_RESPONSE_PAYLOAD_BYTES {
            break;
        }
        if let R::ContextEpochList { ref mut epochs, .. } = resp {
            epochs.push(item);
        }
        cur_bytes += item_bytes;
    }
    Ok(resp)
}
