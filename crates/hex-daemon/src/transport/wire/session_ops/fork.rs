//! Lossless `ForkSession` engine and immutable-branch `EditAndRegenerate` entrypoints.
use super::*;
use hex_core as core;
use rusqlite::{OptionalExtension, params};

fn capped_mode(mode: SessionPermissionMode) -> SessionPermissionMode {
    match mode {
        SessionPermissionMode::ReadOnlyPlan => SessionPermissionMode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval
        | SessionPermissionMode::WorkspaceAuto
        | SessionPermissionMode::FullAutonomy => SessionPermissionMode::ControlledApproval,
    }
}

fn validate_command_id(command_id: &CommandId) -> Result<String> {
    Ok(turns::parse::<core::UuidV7>(command_id.as_str())?.to_string())
}

pub(in crate::transport::wire) fn lookup_fork_idempotency(
    db: &Connection,
    command_id: &CommandId,
    digest: &str,
) -> Result<Option<A>> {
    let key = validate_command_id(command_id)?;
    let existing: Option<(String, String)> = db
        .query_row(
            "SELECT digest, response_json FROM session_forks WHERE command_id=?",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((prior_digest, body)) = existing {
        require(prior_digest == digest)?;
        return Ok(Some(decode(body)?));
    }
    Ok(None)
}

pub(in crate::transport::wire) fn save_fork_idempotency(
    db: &Connection,
    command_id: &CommandId,
    source_session_id: &SessionId,
    digest: &str,
    ack: &A,
) -> Result<()> {
    let key = validate_command_id(command_id)?;
    let body = json(ack)?;
    valid(body.len() < MAX_FRAME - 1024)?;
    db.execute(
        "INSERT INTO session_forks(command_id, source_session_id, digest, response_json)
         VALUES(?,?,?,?)",
        params![key, source_session_id.as_str(), digest, body],
    )?;
    Ok(())
}

/// Core single-transaction lossless fork engine shared by `ForkSession` and `EditAndRegenerate`.
/// Source session (even if archived or sealed) is strictly read-only and never mutated.
pub(in crate::transport::wire) fn fork_in_tx(
    db: &Connection,
    source_session_id: &SessionId,
    up_to_seq: SafeU64,
    title: Option<String>,
) -> Result<SessionSummary> {
    let source = SessionSummary::get(db, source_session_id)?;
    require(!source.is_running && turns::active(db, source_session_id)?.is_empty())?;
    valid(up_to_seq <= source.last_seq)?;
    let avatar_hash = match &source.target {
        SessionTarget::DirectBot { bot_id } => Bot::get(db, bot_id)?.avatar.map(|a| a.hash),
        SessionTarget::GroupChat { group_id } => Group::get(db, group_id)?.avatar.map(|a| a.hash),
    };
    let child_title = match title {
        Some(t) => {
            valid(!t.trim().is_empty() && t.len() <= 256 && !t.chars().any(char::is_control))?;
            clean_display_label(&t, 256)?;
            t
        }
        None => source.title.clone(),
    };
    let child_workspace = match source.workspace.scope_id() {
        Some(scope_id) => match (
            workspace::current(db, scope_id),
            workspace::check_session(db, source.session_id.as_str(), scope_id),
        ) {
            (Ok(active_ws), Ok(())) => active_ws,
            _ => WorkspaceScope::Unbound,
        },
        None => WorkspaceScope::Unbound,
    };
    let ts = now()?;
    let mut child = SessionSummary {
        session_id: SessionId::new(fresh()),
        host_id: ExecutionHostId::local(),
        title: child_title,
        target: source.target.clone(),
        workspace: child_workspace,
        last_seq: up_to_seq,
        is_running: false,
        active_cua_state: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        pinned: false,
        archived: false,
        is_instant: false,
        has_needs_you: false,
        permission_mode: capped_mode(source.permission_mode),
        parent_session_id: Some(source_session_id.clone()),
        forked_from_seq: Some(up_to_seq),
        avatar_hash: avatar_hash.or(source.avatar_hash.clone()),
    };
    workspace::attach(db, &child)?;
    child.save(db)?;
    context::speculative::invalidate_session(db, source_session_id)?;
    history_search::upsert_title(db, &child)?;

    let mut stmt = db.prepare(
        "SELECT seq, body FROM wire_timeline WHERE session=? AND seq>=1 AND seq<=? ORDER BY seq ASC",
    )?;
    let rows: Vec<(i64, String)> = stmt
        .query_map(
            params![source_session_id.as_str(), up_to_seq.get() as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    for (raw_seq, body) in rows {
        let mut entry: TimelineEntry = decode(body)?;
        valid(entry.session_id == *source_session_id && entry.seq.get() as i64 == raw_seq)?;
        sessions::copy_full_text(db, &entry, &child.session_id)?;
        entry.session_id = child.session_id.clone();
        if let TimelineEntryKind::UserMessage {
            reply_to: Some(reply_ref),
            ..
        } = &mut entry.kind
            && reply_ref.target_session_id == *source_session_id
        {
            reply_ref.target_session_id = child.session_id.clone();
        }
        let encoded = json(&entry)?;
        db.execute(
            "INSERT INTO wire_timeline VALUES(?,?,?)",
            params![child.session_id.as_str(), raw_seq, encoded],
        )?;
        settings::avatars::index_previews(db, &entry)?;
        sessions::resolve_assistant_text(db, &mut entry)?;
        history_search::index_entry(db, &child, &entry)?;
        sessions::copy_approval_fold(db, source_session_id, &child.session_id, entry.seq)?;
        context::routing::copy_delivery(db, source_session_id, &child.session_id, entry.seq)?;
    }
    sessions::project_labels(db, std::slice::from_mut(&mut child))?;
    Ok(child)
}

pub(super) fn fork_session(
    k: &Kernel,
    command_id: CommandId,
    source_session_id: SessionId,
    up_to_seq: SafeU64,
    title: Option<String>,
) -> Result<A> {
    let _ = validate_command_id(&command_id)?;
    let digest =
        core::sha256(json(&("fork", &source_session_id, up_to_seq, &title))?.as_bytes()).to_hex();
    let ack = k.store.db.write(move |db| {
        if let Some(cached) = lookup_fork_idempotency(db, &command_id, &digest)? {
            return Ok(cached);
        }
        let session = fork_in_tx(db, &source_session_id, up_to_seq, title)?;
        let ack = A::SessionForked {
            session,
            source_session_id: source_session_id.clone(),
            forked_at_seq: up_to_seq,
        };
        save_fork_idempotency(db, &command_id, &source_session_id, &digest, &ack)?;
        Ok(ack)
    })?;
    k.changes.notify();
    Ok(ack)
}

pub(in crate::transport::wire) fn validate_edit_source(
    db: &Connection,
    session_id: &SessionId,
    target_user_seq: SafeU64,
) -> Result<(SessionSummary, SafeU64)> {
    let source = SessionSummary::get(db, session_id)?;
    workspace::check(db, &source)?;
    if let Some(scope) = source.workspace.scope_id() {
        turns::admission::check_bind(db, scope)?;
    }
    let active = turns::active(db, session_id)?;
    if active
        .iter()
        .any(|t| t.state == TurnState::PausedUnknownSideEffect)
    {
        return Err(Error::OutcomeUnknown);
    }
    require(!source.is_running && !source.archived && active.is_empty())?;
    context::writable(db, session_id)?;
    valid(target_user_seq.get() >= 1 && target_user_seq <= source.last_seq)?;
    let raw: String = db
        .query_row(
            "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
            params![session_id.as_str(), target_user_seq.get() as i64],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Invalid)?;
    let entry = sessions::history_entry(db, session_id, raw)?;
    valid(matches!(entry.kind, TimelineEntryKind::UserMessage { .. }))?;
    let branched_before_seq = safe(target_user_seq.get().saturating_sub(1))?;
    Ok((source, branched_before_seq))
}

pub(super) fn edit_and_regenerate(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let C::EditAndRegenerate {
        command_id,
        session_id,
        target_user_seq,
        new_text,
        reply_target,
        mentions,
        attachment_tokens,
    } = &c
    else {
        return Err(Error::Invalid);
    };
    let _ = validate_command_id(command_id)?;
    valid(!new_text.trim().is_empty() && new_text.len() <= 16_384)?;
    w3_work::inspect(new_text)?;
    let digest = core::sha256(
        json(&(
            "edit_regen",
            session_id,
            target_user_seq,
            new_text,
            reply_target,
            mentions,
            attachment_tokens,
        ))?
        .as_bytes(),
    )
    .to_hex();
    let cid = command_id.clone();
    let d_check = digest.clone();
    if let Some(cached) = k
        .store
        .db
        .call(move |db| lookup_fork_idempotency(db, &cid, &d_check))?
    {
        return Ok(cached);
    }
    turns::ops::submit_edit_and_regenerate(k, s, c, digest)
}
