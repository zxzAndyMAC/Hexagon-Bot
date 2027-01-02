//! `CommandRequest::SteerTurn` dispatch, 0-DB-lock fail-closed guard,
//! `hex_core::steer_policy::evaluate_steer` routing, and `StreamDeltaEvent::TurnSteered`.

pub(in crate::transport::wire) use super::steer_mailbox::AcpCapabilityRegistry;
pub(in crate::transport::wire::turns) use super::steer_mailbox::{
    SteerMailbox, format_steer_preview, to_wire_disposition,
};
use super::*;
use hex_core::{
    SteerAction, SteerCapability as CoreSteerCap, SteerEvalInput, SteerRejectReason,
    TurnSteerPhase, UnattendedGuardInput, evaluate_steer,
};
use std::time::Duration;

/// Handles `CommandRequest::SteerTurn` with 0-DB-lock `PausedUnknownSideEffect` fast rejection,
/// `hex_core::steer_policy::evaluate_steer` routing, and one-time `AssetStore` redemption.
pub(in crate::transport::wire) fn handle_steer_turn(
    k: &Kernel,
    s: &Session,
    session_id: SessionId,
    turn_id: TurnId,
    text: String,
    attachment_tokens: Vec<AttachmentToken>,
) -> Result<A> {
    k.gate.application(s)?;
    k.principal(s)?;

    // Step 1 (0 DB lock): fail-closed immediately if active turn has unknown_side_effect.
    if k.turns.is_unknown_side_effect_fast(&session_id, &turn_id) {
        return Err(Error::OutcomeUnknown);
    }

    valid(
        text.len() <= MAX_STEER_TEXT_BYTES
            && !text.contains(['\0', '\x1b'])
            && attachment_tokens.len() <= MAX_STEER_ATTACHMENT_TOKENS,
    )?;

    core::SecretRedactor::new()
        .inspect(&text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    let live_slot = k.turns.lookup_steer_slot(&session_id, &turn_id);
    let sid = session_id.clone();
    let tid = turn_id.clone();
    let (archived_or_ro, db_unknown, active_row, db_backend_id) = k.store.db.call(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        let ro = summary.archived || context::writable(db, &sid).is_err();
        let act = Active::find(db, &tid)?;
        let unknown = act
            .as_ref()
            .is_some_and(|a| a.summary.state == TurnState::PausedUnknownSideEffect);
        let backend = act.as_ref().map(|a| a.summary.backend_id.clone());
        Ok((ro, unknown, act, backend))
    })?;

    // A completed turn can still have a mailbox until its runner drops the slot.
    let live_slot = live_slot.filter(|_| {
        active_row
            .as_ref()
            .is_some_and(|a| a.session_id == session_id)
    });
    let (phase, capability, mailbox_opt) = if let Some(slot) = live_slot {
        let (mut ph, cap, is_maint, preempted) = slot.steer.state_snapshot();
        if preempted {
            ph = TurnSteerPhase::TerminalOrIdle;
        } else if is_maint {
            ph = TurnSteerPhase::CompactingOrMaintenance;
        } else if k.turns.has_pending_approval(&turn_id) {
            ph = TurnSteerPhase::AwaitingApproval;
        }
        (ph, cap, Some(slot.steer))
    } else if db_unknown {
        (
            TurnSteerPhase::PausedUnknownSideEffect,
            CoreSteerCap::Unsupported,
            None,
        )
    } else if let Some(act) = &active_row {
        if act.session_id != session_id {
            return Err(Error::Denied);
        }
        let cap = k.providers.route(&act.summary.backend_id).map_or(
            CoreSteerCap::CancelAndRequeue,
            |r| {
                if r.native().is_none() {
                    CoreSteerCap::ActiveToolBoundary
                } else {
                    CoreSteerCap::CancelAndRequeue
                }
            },
        );
        (TurnSteerPhase::OpeningOrPreparing, cap, None)
    } else {
        (
            TurnSteerPhase::TerminalOrIdle,
            CoreSteerCap::Unsupported,
            None,
        )
    };

    let has_attachments = !attachment_tokens.is_empty();
    let eval_input = SteerEvalInput {
        capability,
        phase: if db_unknown {
            TurnSteerPhase::PausedUnknownSideEffect
        } else {
            phase
        },
        text: &text,
        has_attachments,
        is_disconnected_or_grace_expired: false,
        allow_cancel_requeue_fallback: false,
        unattended: UnattendedGuardInput {
            is_unattended_origin: false,
            active_turn_running: mailbox_opt.is_some() || active_row.is_some(),
            has_pending_human_approval: k.turns.has_pending_approval(&turn_id),
            has_unknown_side_effect: db_unknown,
            workspace_dirty_conflict: false,
            quota_hard_skipped: false,
            spend_cap_reached: false,
            session_archived_or_handed_off: archived_or_ro,
            steer_depth_exceeded: false,
        },
    };
    let action = evaluate_steer(&eval_input);
    if let SteerAction::Reject(reason) = action {
        return Err(map_reject_reason(reason));
    }

    // Non-destructive routing: only reserve mailbox capacity and redeem one-time attachment
    // tokens on paths that actually enqueue live steering (`InjectAtToolBoundary` /
    // `InjectOverlappingPrompt`). Queued/unknown/requeue/full/preempted paths burn 0 tokens.
    let result = match action {
        SteerAction::QueueAfterActive => {
            let preview = format_steer_preview(&text, &[]);
            emit_steer_event(
                &k.store,
                &k.changes,
                &session_id,
                &turn_id,
                SteerDisposition::QueuedAfterActive,
                preview,
            )?;
            Ok(A::TurnSteered {
                session_id,
                turn_id,
                disposition: SteerDisposition::QueuedAfterActive,
                steer_seq: None,
                reason: Some("Turn is opening or completing; queued after active turn".into()),
            })
        }
        SteerAction::InjectAtToolBoundary => {
            let mailbox = mailbox_opt.ok_or(Error::Stale)?;
            let slot = mailbox.try_reserve()?;
            let full_text = redeem_steer_attachments(
                k,
                s,
                &session_id,
                db_backend_id.as_ref(),
                text,
                attachment_tokens,
            )?;
            let preview = format_steer_preview(&full_text, &[]);
            let (seq, _) = slot.commit(full_text, preview, false)?;
            Ok(A::TurnSteered {
                session_id,
                turn_id,
                // The sequence acknowledges mailbox admission. Only the HTTP
                // response can confirm delivery. QueuedAfterActive would resend.
                disposition: SteerDisposition::Unknown,
                steer_seq: Some(safe(seq)?),
                reason: Some("Queued for tool boundary, awaiting upstream acceptance".into()),
            })
        }
        SteerAction::InjectOverlappingPrompt => {
            let mailbox = mailbox_opt.ok_or(Error::Stale)?;
            let slot = mailbox.try_reserve()?;
            let full_text = redeem_steer_attachments(
                k,
                s,
                &session_id,
                db_backend_id.as_ref(),
                text,
                attachment_tokens,
            )?;
            let preview = format_steer_preview(&full_text, &[]);
            let (seq, rx) = slot.commit(full_text, preview, true)?;
            let wait = Duration::from_millis(hex_core::ACP_STEER_GRACE_MS.saturating_add(500));
            let disposition = match rx.and_then(|r| r.recv_timeout(wait).ok()) {
                Some(d) => d,
                None => SteerDisposition::Unknown,
            };
            Ok(A::TurnSteered {
                session_id,
                turn_id,
                disposition,
                steer_seq: Some(safe(seq)?),
                reason: (disposition == SteerDisposition::Unknown)
                    .then(|| "ACP steering confirmation timed out; outcome unknown".into()),
            })
        }
        SteerAction::InterruptAndRequeue => Ok(A::TurnSteered {
            session_id,
            turn_id,
            disposition: SteerDisposition::InterruptedForRequeue,
            steer_seq: None,
            reason: None,
        }),
        SteerAction::ReportHonestUnknown => {
            let preview = format_steer_preview(&text, &[]);
            emit_steer_event(
                &k.store,
                &k.changes,
                &session_id,
                &turn_id,
                SteerDisposition::Unknown,
                preview,
            )?;
            Ok(A::TurnSteered {
                session_id,
                turn_id,
                disposition: SteerDisposition::Unknown,
                steer_seq: None,
                reason: Some("Transport state unknown".into()),
            })
        }
        SteerAction::Reject(r) => Err(map_reject_reason(r)),
    };
    if let Ok(A::TurnSteered {
        session_id,
        turn_id,
        ..
    }) = &result
    {
        k.logs.turn(session_id, turn_id, Tag::Steered, None, None);
    }
    result
}

/// Validates and redeems one-time steer attachment tokens after mailbox capacity is reserved.
/// Rejects image attachments fail-closed (`ErrorCode::Unsupported`) before consuming any tokens.
pub(super) fn redeem_steer_attachments(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
    backend_id: Option<&BackendId>,
    mut full_text: String,
    attachment_tokens: Vec<AttachmentToken>,
) -> Result<String> {
    if attachment_tokens.is_empty() {
        return Ok(full_text);
    }
    valid(
        attachment_tokens
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == attachment_tokens.len(),
    )?;
    let owner = k.media_owner(s)?;
    for token in &attachment_tokens {
        if k.assets.peek_attachment_kind(owner, session_id, token)? == AttachmentKind::Image {
            return Err(Error::Rpc(ErrorCode::Unsupported));
        }
    }
    let mut resources = input::Resources::default();
    let mut redeemed_refs = Vec::new();
    resources.redeem(k, s, session_id, &mut redeemed_refs, attachment_tokens)?;
    if let Some(bid) = backend_id {
        resources.check(&k.providers, bid)?;
    }
    for item in &resources.items {
        match item {
            agent::Attachment::Text(doc) => {
                full_text.push_str("\n\n");
                full_text.push_str(doc);
            }
            agent::Attachment::Folder { entries, .. } => {
                full_text.push_str("\n\n[attached folder: ");
                full_text.push_str(&entries.join(", "));
                full_text.push(']');
            }
            agent::Attachment::Image { .. } => return Err(Error::Rpc(ErrorCode::Unsupported)),
            agent::Attachment::StagedImage { .. } => return Err(Error::Denied),
        }
    }
    valid(full_text.len() <= MAX_STEER_TEXT_BYTES * 2)?;
    core::SecretRedactor::new()
        .inspect(&full_text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    Ok(full_text)
}

fn map_reject_reason(reason: SteerRejectReason) -> Error {
    match reason {
        SteerRejectReason::PausedUnknownSideEffect => Error::OutcomeUnknown,
        SteerRejectReason::UnsupportedBackend => Error::Rpc(ErrorCode::Unsupported),
        SteerRejectReason::SessionArchivedOrHandedOff
        | SteerRejectReason::UnattendedGuardBlocked => Error::Denied,
        SteerRejectReason::EmptyInput => Error::Public(
            ErrorCode::ValidationFailed,
            "steer input text must not be empty",
        ),
        SteerRejectReason::SlashCommandForbidden => Error::Public(
            ErrorCode::ValidationFailed,
            "slash commands cannot be injected as live steer",
        ),
        SteerRejectReason::MaintenanceTurnForbidden => Error::Public(
            ErrorCode::ValidationFailed,
            "live steer is forbidden during maintenance turns",
        ),
    }
}

pub(super) fn emit_steer_event(
    store: &Store,
    changes: &Changes,
    session_id: &SessionId,
    turn_id: &TurnId,
    disposition: SteerDisposition,
    preview: String,
) -> Result<()> {
    let sid = session_id.clone();
    let tid = turn_id.clone();
    store.db.write(move |db| {
        let Some(active) = Active::find(db, &tid)? else {
            return Ok(());
        };
        require(active.session_id == sid)?;
        emit(db, &active, disposition, preview)
    })?;
    changes.notify();
    Ok(())
}

fn emit(
    db: &Connection,
    active: &Active,
    disposition: SteerDisposition,
    preview: String,
) -> Result<()> {
    let ts = now()?;
    active.emit(db, |seq| StreamDeltaEvent::TurnSteered {
        session_id: active.session_id.clone(),
        turn_id: active.turn_id.clone(),
        bot_id: active.summary.bot_id.clone(),
        attempt_epoch: active.summary.attempt_epoch,
        seq,
        disposition,
        preview,
        timestamp_ms: ts,
    })
}

impl SteerMailbox {
    pub(super) fn stage_confirmed(
        &self,
        db: &Connection,
        active: &Active,
        limit: usize,
    ) -> Result<Vec<SteerDisposition>> {
        let confirmed = self.confirmed()?;
        let mut outcomes = Vec::with_capacity(confirmed.len());
        for ack in confirmed.iter().take(limit) {
            let entry = &ack.entry;
            if project::guard_visible(&ack.redactor, &ack.secret, &entry.full_text).is_err() {
                outcomes.push(SteerDisposition::Unknown);
                continue;
            }
            outcomes.push(SteerDisposition::Injected);
            let mut session = SessionSummary::get(db, &active.session_id)?;
            let seq = sessions::append(
                db,
                &mut session,
                TimelineEntryKind::UserMessage {
                    text: entry.full_text.clone(),
                    attachments: vec![],
                    mentions: vec![],
                    reply_to: None,
                    steered_turn_id: Some(active.turn_id.clone()),
                },
            )?;
            context::routing::admit_at(db, &session, &active.summary.bot_id, seq)?;
            emit(
                db,
                active,
                SteerDisposition::Injected,
                format_steer_preview(&entry.preview, &ack.secret),
            )?;
        }
        Ok(outcomes)
    }

    pub(super) fn flush_confirmed(
        &self,
        rt: &Runtime,
        active: &Active,
        control: &Control,
        flush: Option<coalesce::PendingFlush>,
    ) -> Result<()> {
        if self.confirmed()?.is_empty() {
            return Ok(());
        }
        let mailbox = self.clone();
        let turn = active.turn_id.clone();
        let epoch = active.summary.attempt_epoch;
        let partial = control.partial.clone();
        let output = control.token.lock().map_err(|_| Error::Stopped)?.clone();
        rt.store.db.write_transaction(move |tx| {
            let Some(active) = Active::find(&tx, &turn)? else {
                return require(mailbox.confirmed()?.is_empty());
            };
            require(active.summary.attempt_epoch == epoch)?;
            if mailbox.confirmed()?.is_empty() {
                return Ok(());
            }
            let state = partial.lock().map_err(|_| Error::Stopped)?;
            // Native ACKs can queue ahead of the host. Each event owns a single boundary.
            let limit = if flush.is_some() { 1 } else { usize::MAX };
            tx.execute_batch("SAVEPOINT segment")?;
            let segment = state.append(&tx, &active)?;
            let mut outputs = vec![&output];
            outputs.extend(segment);
            if let Some(batch) = flush
                && !output.is_cancelled()
                && (segment.is_some() || batch.text.is_none())
            {
                coalesce::emit_pending_flush(&tx, &active, batch)?;
            }
            let mut leases = state.channel.iter().map(|c| c.revocation()).collect();
            let guards = TurnCancel::publication_guards(&mut outputs, &mut leases);
            if guards.is_none() || state.channel.as_ref().is_some_and(|c| c.is_revoked()) {
                tx.execute_batch("ROLLBACK TO segment")?;
            }
            let outcomes = mailbox.stage_confirmed(&tx, &active, limit)?;
            tx.commit()?;
            drop(guards);
            mailbox.committed(outcomes);
            Ok(())
        })?;
        rt.changes.notify();
        Ok(())
    }
}
