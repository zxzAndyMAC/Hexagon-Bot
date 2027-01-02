//! In-memory approval broker bridging live DirectLlm coding tools (`apply_patch`,
//! `run_shell`) with `CommandRequest::ResolveToolApproval` and `tool_approvals`.

use super::super::*;
use rusqlite::params;
use std::sync::{Arc, Mutex, mpsc};

/// Stored JSON shape compatible with `turns::approval::entries` (`ListNeedsYou`) and
/// `turns::approval::cancel_turn` so live coding-tool approvals unify cleanly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredGuardian {
    verdict: GuardianVerdictKind,
    source: GuardianReviewSource,
    risk_note: String,
}

impl From<&guardian::GuardianAnnotation> for StoredGuardian {
    fn from(g: &guardian::GuardianAnnotation) -> Self {
        Self {
            verdict: g.verdict,
            source: g.source,
            risk_note: g.risk_note.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionGrantBucket {
    WorkspaceWriteNonDestructive,
    WorkspaceSafeCommand,
}

#[derive(Serialize, Deserialize)]
struct LiveTicket {
    entry: NeedsYouEntry,
    // Keep the attested entry intact. Only the display copy may enter the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_target: Option<String>,
    generation: Option<String>,
    turn: TurnSummary,
    args: [u8; 32],
    subject: [u8; 32],
    call: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_min_autonomy: Option<AutonomyTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guardian: Option<StoredGuardian>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant_bucket: Option<SessionGrantBucket>,
}

struct PendingWaiter {
    started: Option<Instant>,
    delegated_specialist: bool,
    store: Store,
    changes: Changes,
    session_id: SessionId,
    turn_id: TurnId,
    requires_host_approval_receipt: bool,
    tx: Option<mpsc::SyncSender<ToolApprovalResolution>>,
}

#[derive(Clone, Default)]
pub(in crate::transport::wire::turns) struct ApprovalBroker {
    pub(in crate::transport::wire::turns) logs: Option<Arc<Logs>>,
    pub(in crate::transport::wire::turns::live) delegated_specialist: bool,
    pending: Arc<Mutex<HashMap<ToolApprovalId, PendingWaiter>>>,
    // Only the turn-local clone holds this link. A stale bridge must fail closed.
    pub(in crate::transport::wire::turns::live) shadow:
        Option<std::sync::Weak<Mutex<TurnShadowBoundary>>>,
}

pub(in crate::transport::wire::turns::live) struct ApprovalRequestSpec<'a> {
    pub active: &'a Active,
    pub scope_id: Option<&'a WorkspaceScopeId>,
    pub generation: Option<&'a str>,
    pub call_id: &'a str,
    pub tool_name: &'a str,
    pub target: &'a str,
    pub receipt_target: Option<String>,
    pub tier: AutonomyTier,
    pub requires_host_approval_receipt: bool,
    pub high_severity: bool,
    pub guardian: Option<guardian::GuardianAnnotation>,
    pub mcp_min_autonomy: Option<AutonomyTier>,
}

impl ApprovalBroker {
    pub(in crate::transport::wire::turns::live) fn policy(
        &self,
        a: &Active,
        tool: Tag,
        decision: Tag,
        reason: Tag,
        preview: Option<&str>,
    ) {
        if let Some(logs) = self.logs.as_ref().filter(|l| l.enabled()) {
            let reason = if decision == Tag::EscalateL2
                && preview.is_some_and(|s| s.split_ascii_whitespace().next() == Some("npx"))
            {
                Tag::NpxL2
            } else {
                reason
            };
            logs.policy(
                &a.session_id,
                &a.turn_id,
                tool,
                decision,
                reason,
                if decision == Tag::Deny { preview } else { None },
            );
        }
    }
    pub(in crate::transport::wire::turns::live) fn expire(
        &self,
        id: &ToolApprovalId,
    ) -> Result<()> {
        self.retire_as(id, Tag::Timeout)?;
        self.remove(id).map_err(|_| Error::Stale)
    }
    pub(in crate::transport::wire::turns::live) fn boundary(
        &self,
    ) -> Result<Option<SharedBoundary>> {
        self.shadow
            .as_ref()
            .map(|link| link.upgrade().ok_or(Error::Stale))
            .transpose()
    }

    pub(in crate::transport::wire::turns::live) fn register(
        &self,
        rt: &Runtime,
        spec: ApprovalRequestSpec<'_>,
    ) -> Result<(ToolApprovalId, mpsc::Receiver<ToolApprovalResolution>)> {
        self.register_with_bucket(rt, spec, None)
    }

    pub(in crate::transport::wire::turns::live) fn register_with_bucket(
        &self,
        rt: &Runtime,
        spec: ApprovalRequestSpec<'_>,
        grant_bucket: Option<SessionGrantBucket>,
    ) -> Result<(ToolApprovalId, mpsc::Receiver<ToolApprovalResolution>)> {
        let approval_id: ToolApprovalId = fresh().into();
        let target_bounded = truncate_utf8(spec.target, 512);
        let summary = format!("{} — {}", spec.tool_name, target_bounded);
        let entry = NeedsYouEntry {
            item_id: fresh().into(),
            title: "Tool permission".into(),
            summary,
            severity: if spec.high_severity {
                NeedsYouSeverity::High
            } else {
                NeedsYouSeverity::Medium
            },
            workspace_scope_id: spec.scope_id.cloned(),
            bot_id: Some(spec.active.summary.bot_id.clone()),
            detail: NeedsYouDetail::ToolApproval {
                session_id: spec.active.session_id.clone(),
                turn_id: Some(spec.active.turn_id.clone()),
                approval_id: approval_id.clone(),
                tool_name: spec.tool_name.to_owned(),
                target: target_bounded.clone(),
                tier: spec.tier,
                requires_host_approval_receipt: spec.requires_host_approval_receipt,
            },
            requires_host_approval_receipt: spec.requires_host_approval_receipt,
            rev: 1.into(),
            created_at_ms: now()?,
        };
        let shown = spec.receipt_target.as_ref().unwrap_or(&target_bounded);
        let receipt = ToolReceiptSummary {
            call_id: spec.call_id.to_owned(),
            tool_name: spec.tool_name.to_owned(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Running,
            summary: format!("{} — {}", spec.tool_name, shown),
            digest: None,
            affected_target: Some(shown.clone()),
            payload: Some(ToolReceiptPayload::Approval {
                approval_id: approval_id.clone(),
                tool_name: spec.tool_name.to_owned(),
                target: shown.clone(),
                tier: spec.tier,
                requires_host_approval_receipt: spec.requires_host_approval_receipt,
                resolution: None,
                guardian_verdict: spec.guardian.as_ref().map(|g| g.verdict),
                guardian_source: spec.guardian.as_ref().map(|g| g.source),
                guardian_risk_note: spec.guardian.as_ref().map(|g| g.risk_note.clone()),
            }),
        };
        let stored_guardian = spec.guardian.as_ref().map(StoredGuardian::from);
        let boundary = self.boundary()?;
        let mut segment = boundary
            .as_ref()
            .map(|b| b.lock().map_err(|_| Error::Stopped))
            .transpose()?;
        let paused = if let Some(b) = segment.as_mut() {
            require(b.lane.active.turn_id == spec.active.turn_id)?;
            b.pause_for_human()?
        } else {
            false
        };
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self.pending.lock().map_err(|_| Error::Stopped)?;
            map.insert(
                approval_id.clone(),
                PendingWaiter {
                    started: self
                        .logs
                        .as_ref()
                        .filter(|l| l.enabled())
                        .map(|_| Instant::now()),
                    delegated_specialist: self.delegated_specialist,
                    store: rt.store.clone(),
                    changes: rt.changes.clone(),
                    session_id: spec.active.session_id.clone(),
                    turn_id: spec.active.turn_id.clone(),
                    requires_host_approval_receipt: spec.requires_host_approval_receipt,
                    tx: Some(tx),
                },
            );
        }
        let aid = approval_id.clone();
        let active = spec.active.clone();
        let scope_str = spec.scope_id.map(|s| s.as_str().to_owned());
        let generation = spec.generation.map(str::to_owned);
        let tool_name = spec.tool_name.to_owned();
        let call_id = spec.call_id.to_owned();
        let tier = spec.tier;
        let mcp_min_autonomy = spec.mcp_min_autonomy;
        let db_res =
            rt.store.db.write(move |db| {
                if paused {
                    require(db.execute(
                    "UPDATE wire_records SET body=json_set(body,'$.reason','paused_for_human')
                     WHERE kind=?1 AND id=?2 AND json_extract(body,'$.state')='Pending'",
                    params![KIND_TURN_SHADOW_INTERRUPTED, active.turn_id.as_str()],
                )? == 1)?;
                }
                let (args, subject) = approval::live_tool_digests(
                    db,
                    &active.session_id,
                    &active.summary.bot_id,
                    &tool_name,
                    &target_bounded,
                    tier,
                    mcp_min_autonomy,
                )?;
                let ticket = LiveTicket {
                    entry,
                    receipt_target: spec.receipt_target,
                    generation,
                    turn: active.summary.clone(),
                    args,
                    subject,
                    call: call_id,
                    mcp_min_autonomy,
                    guardian: stored_guardian,
                    grant_bucket,
                };
                db.execute(
                    "INSERT INTO tool_approvals(id,session,scope,body) VALUES(?,?,?,?)",
                    params![
                        aid.as_str(),
                        active.session_id.as_str(),
                        scope_str.as_deref(),
                        json(&ticket)?
                    ],
                )?;
                w3_bots::check_inbox(db)?;
                w3_bots::refresh_pending(db, &active.session_id)?;
                active.publish_tool(db, receipt, None)?;
                Ok(())
            });
        if let Err(err) = db_res {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&approval_id);
            }
            if let Some(b) = segment.as_ref() {
                b.cancel.cancel();
            }
            return Err(err);
        }
        if let Some(b) = segment.as_mut() {
            b.waiters.insert(approval_id.clone());
        }
        drop(segment);
        if let Some(logs) = &self.logs {
            let a = spec.active;
            logs.approval(
                &a.session_id,
                &a.turn_id,
                &approval_id,
                Tag::Requested,
                self.delegated_specialist,
                0,
            );
            if paused {
                logs.turn(&a.session_id, &a.turn_id, Tag::PausedHuman, None, None);
            }
        }
        rt.changes.notify();
        Ok((approval_id, rx))
    }

    /// Resolves a pending live coding-tool approval if `approval_id` belongs to this broker.
    /// Returns `Ok(None)` when the approval belongs to legacy `turns::approval::resolve`.
    pub(in crate::transport::wire::turns) fn resolve(
        &self,
        k: &Kernel,
        s: &Session,
        c: &C,
    ) -> Result<Option<A>> {
        let C::ResolveToolApproval {
            session_id,
            approval_id,
            resolution,
            note,
            host_approval_receipt_id,
        } = c
        else {
            return Ok(None);
        };
        let _decision = k.turns.decisions.lock().map_err(|_| Error::Stopped)?;
        let (tid, req_host_receipt) = {
            let map = self.pending.lock().map_err(|_| Error::Stopped)?;
            let Some(entry) = map.get(approval_id) else {
                return Ok(None);
            };
            if entry.session_id != *session_id {
                return Err(Error::Denied);
            }
            (entry.turn_id.clone(), entry.requires_host_approval_receipt)
        };
        if let Some(n) = note.as_ref().filter(|v| !v.trim().is_empty()) {
            valid(n.len() <= 1024)?;
            clean(n)?;
        }
        let reusable = *resolution == ToolApprovalResolution::ApprovedSession;
        let required =
            reusable || (*resolution == ToolApprovalResolution::ApprovedOnce && req_host_receipt);
        if required != host_approval_receipt_id.is_some() {
            return Err(Error::Denied);
        }
        let grant = host_approval_receipt_id
            .as_ref()
            .map(|id| k.take_grant(s, id));
        let cmd_for_grant = c.clone();
        let sid = session_id.clone();
        let aid = approval_id.clone();
        let res = *resolution;
        let result = k.store.db.write(move |db| {
            let (expected_sid, db_req_host) = approval::verify_pending_live_ticket(db, &aid)?;
            if expected_sid != sid {
                return Err(Error::Denied);
            }
            let db_required =
                reusable || (res == ToolApprovalResolution::ApprovedOnce && db_req_host);
            if db_required != grant.is_some() {
                return Err(Error::Denied);
            }
            if let Some(grant) = grant {
                grant?.consume(db, &cmd_for_grant)?;
            }
            let raw_body: String = db.query_row(
                "SELECT body FROM tool_approvals WHERE id=? AND resolution IS NULL",
                [aid.as_str()],
                |r| r.get(0),
            )?;
            let ticket = decode::<LiveTicket>(raw_body)?;
            let persist_reusable = reusable && ticket.grant_bucket.is_some();
            let updated = db.execute(
                "UPDATE tool_approvals SET resolution=?,reusable=? WHERE id=? AND resolution IS NULL",
                params![json(&res)?, persist_reusable, aid.as_str()],
            )?;
            require(updated == 1)?;
            w3_bots::refresh_pending(db, &sid)?;
            if let Ok(active) = Active::get(db, &tid)
                && let Some(receipt) = build_settled_receipt(&ticket, res)
            {
                active.publish_tool(db, receipt, None)?;
            }
            Ok(A::ToolApprovalResolved {
                session_id: sid,
                approval_id: aid,
                resolution: res,
                resolved_at_ms: now()?,
            })
        });
        if matches!(result, Err(Error::Stale)) {
            // A stale host receipt must not cancel a still-valid ticket.
            let key = approval_id.clone();
            if k.store.db.call(move |db| {
                Ok(matches!(
                    approval::verify_pending_live_ticket(db, &key),
                    Err(Error::Stale)
                ))
            })? {
                self.retire(approval_id)?;
            }
        }
        let ack = result?;
        let waiter = self
            .pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(approval_id));
        if let Some(tx) = waiter.as_ref().and_then(|w| w.tx.as_ref()) {
            let _ = tx.send(res);
        }
        drop(_decision);
        if let Some(w) = &waiter
            && let Some(logs) = self.logs.as_ref().filter(|l| l.enabled())
        {
            let state = if res == ToolApprovalResolution::Rejected {
                Tag::Declined
            } else {
                Tag::Approved
            };
            logs.approval(
                &w.session_id,
                &w.turn_id,
                approval_id,
                state,
                w.delegated_specialist,
                w.started.map_or(0, |s| s.elapsed().as_millis() as u64),
            );
        }
        k.changes.notify();
        Ok(Some(ack))
    }

    pub(in crate::transport::wire::turns) fn cancel_turn(&self, turn_id: &TurnId) {
        let ids: Vec<_> = self
            .pending
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(_, w)| w.turn_id == *turn_id)
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            // The terminal ledger sweep is the fallback during teardown.
            let _ = self.retire(&id);
        }
    }

    // Do not race a committed decision whose sender has not run yet. Only a
    // deleted row closes the channel without a reply.
    pub(in crate::transport::wire::turns::live) fn recheck(
        &self,
        id: &ToolApprovalId,
        last: &mut std::time::Instant,
    ) -> Result<()> {
        if last.elapsed() < std::time::Duration::from_millis(250) {
            return Ok(());
        }
        *last = std::time::Instant::now();
        let Some(store) = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .map(|w| w.store.clone())
        else {
            return Ok(());
        };
        let key = id.clone();
        if store
            .db
            .call(move |db| is_pending_in_db(db, &key))?
            .is_none()
        {
            self.pending.lock().map_err(|_| Error::Stopped)?.remove(id);
        }
        Ok(())
    }

    pub(in crate::transport::wire::turns) fn remove(
        &self,
        approval_id: &ToolApprovalId,
    ) -> Result<()> {
        if let Some(boundary) = self.boundary()? {
            let mut b = boundary.lock().map_err(|_| Error::Stopped)?;
            if !b.cancel.is_cancelled()
                && !self
                    .pending
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .contains_key(approval_id)
            {
                let debug = self
                    .logs
                    .as_ref()
                    .filter(|l| l.enabled() && b.paused_for_human.is_some())
                    .map(|logs| {
                        let a = &b.lane.active;
                        (logs, a.session_id.clone(), a.turn_id.clone())
                    });
                b.resume_after_human(approval_id.clone())
                    .inspect_err(|_| b.cancel.cancel())?;
                drop(b);
                if let Some((logs, s, t)) = debug {
                    logs.approval(
                        &s,
                        &t,
                        approval_id,
                        Tag::Resumed,
                        self.delegated_specialist,
                        0,
                    );
                    logs.turn(&s, &t, Tag::ResumedHuman, None, None);
                }
                return Ok(());
            }
            b.cancel.cancel();
            drop(b);
            self.retire(approval_id)?;
            return Err(Error::Stale);
        }
        self.retire(approval_id)
    }

    pub(in crate::transport::wire::turns::live) fn retire(
        &self,
        approval_id: &ToolApprovalId,
    ) -> Result<()> {
        self.retire_as(approval_id, Tag::Cancelled)
    }
    fn retire_as(&self, approval_id: &ToolApprovalId, state: Tag) -> Result<()> {
        let Some(waiter) = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .remove(approval_id)
        else {
            return Ok(());
        };
        let aid = approval_id.clone();
        // A terminal reply and cancellation can race. Only the winner changes the ticket and inbox.
        let debug = self
            .logs
            .as_ref()
            .filter(|l| l.enabled())
            .map(|logs| (logs, waiter.session_id.clone()));
        let changed = waiter.store.db.write(move |db| {
            use rusqlite::OptionalExtension;
            let rejected = ToolApprovalResolution::Rejected;
            let row = db
                .query_row(
                    "UPDATE tool_approvals SET resolution=?,reusable=0
                 WHERE id=? AND resolution IS NULL RETURNING body",
                    params![json(&rejected)?, aid.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            if let Some(body) = row {
                w3_bots::refresh_pending(db, &waiter.session_id)?;
                publish_closed(db, &waiter.session_id, body)?;
                return Ok(true);
            }
            Ok(false)
        })?;
        if changed && let Some((logs, s)) = debug {
            logs.approval(
                &s,
                &waiter.turn_id,
                approval_id,
                state,
                waiter.delegated_specialist,
                waiter.started.map_or(0, |s| s.elapsed().as_millis() as u64),
            );
        }
        waiter.changes.notify();
        Ok(())
    }

    pub(in crate::transport::wire::turns) fn has_pending_for_turn(&self, turn_id: &TurnId) -> bool {
        self.pending
            .lock()
            .is_ok_and(|map| map.values().any(|w| w.turn_id == *turn_id))
    }
}

fn is_pending_in_db(db: &Connection, id: &ToolApprovalId) -> Result<Option<bool>> {
    use rusqlite::OptionalExtension;
    Ok(db
        .query_row(
            "SELECT resolution IS NULL FROM tool_approvals WHERE id=?",
            [id.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}

pub(in crate::transport::wire::turns) fn publish_closed(
    db: &Connection,
    sid: &SessionId,
    body: String,
) -> Result<()> {
    let ticket: LiveTicket = decode(body)?;
    if let Some(active) = Active::find(db, &ticket.turn.turn_id)?
        && active.session_id == *sid
        && active.summary.bot_id == ticket.turn.bot_id
        && active.summary.attempt_epoch == ticket.turn.attempt_epoch
        && let Some(mut receipt) = build_settled_receipt(&ticket, ToolApprovalResolution::Rejected)
    {
        receipt.summary = "Approval closed without authorization".into();
        active.publish_tool(db, receipt, None)?;
    }
    Ok(())
}

fn build_settled_receipt(
    ticket: &LiveTicket,
    resolution: ToolApprovalResolution,
) -> Option<ToolReceiptSummary> {
    let NeedsYouDetail::ToolApproval {
        approval_id,
        tool_name,
        target,
        tier,
        requires_host_approval_receipt,
        ..
    } = &ticket.entry.detail
    else {
        return None;
    };
    let target = match ticket.receipt_target.as_deref() {
        Some(shown) => shown,
        None if matches!(
            tool_name.as_str(),
            "native_command" | "native_unknown" | "run_shell"
        ) =>
        {
            "<command>"
        }
        None => target,
    };
    let rejected = resolution == ToolApprovalResolution::Rejected;
    Some(ToolReceiptSummary {
        call_id: ticket.call.clone(),
        tool_name: tool_name.clone(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: if rejected {
            ToolExecutionStatus::Failed
        } else {
            ToolExecutionStatus::Running
        },
        summary: if rejected {
            "User denied tool execution".into()
        } else {
            format!("{tool_name} approved")
        },
        digest: None,
        affected_target: Some(target.to_owned()),
        payload: Some(ToolReceiptPayload::Approval {
            approval_id: approval_id.clone(),
            tool_name: tool_name.clone(),
            target: target.to_owned(),
            tier: *tier,
            requires_host_approval_receipt: *requires_host_approval_receipt
                || ticket.entry.requires_host_approval_receipt,
            resolution: Some(resolution),
            guardian_verdict: ticket.guardian.as_ref().map(|g| g.verdict),
            guardian_source: ticket.guardian.as_ref().map(|g| g.source),
            guardian_risk_note: ticket.guardian.as_ref().map(|g| g.risk_note.clone()),
        }),
    })
}

pub(in crate::transport::wire::turns::live) fn settled_receipts_for_turn(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Vec<ToolReceiptSummary>> {
    settled_for_turn(db, session_id, turn_id, false)
}

// Skill checks must compare exact authorized paths, never shortened display strings.
pub(in crate::transport::wire::turns::live) fn write_authorizations(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Vec<ToolReceiptSummary>> {
    settled_for_turn(db, session_id, turn_id, true)
}

fn settled_for_turn(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
    writes_only: bool,
) -> Result<Vec<ToolReceiptSummary>> {
    let mut stmt = db.prepare(
        "SELECT body, resolution FROM tool_approvals
         WHERE session=? AND json_extract(body,'$.turn.turn_id')=?
           AND resolution IS NOT NULL
         ORDER BY rowid ASC",
    )?;
    let mut receipts = Vec::new();
    for row in stmt.query_map(params![session_id.as_str(), turn_id.as_str()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (raw_body, raw_res) = row?;
        let Ok(resolution) = serde_json::from_str::<ToolApprovalResolution>(&raw_res) else {
            continue;
        };
        let mut ticket: LiveTicket = decode(raw_body)?;
        if writes_only {
            if !matches!(&ticket.entry.detail,NeedsYouDetail::ToolApproval{tool_name,..} if matches!(tool_name.as_str(),"native_write"|"apply_patch"))
            {
                continue;
            }
            ticket.receipt_target = None;
        }
        if ticket.turn.turn_id != *turn_id {
            continue;
        }
        if let Some(receipt) = build_settled_receipt(&ticket, resolution) {
            receipts.push(receipt);
        }
    }
    Ok(receipts)
}

impl LiveTicket {
    fn matches_grant(
        &self,
        id: &str,
        session: &SessionId,
        turn: &TurnSummary,
        scope: &WorkspaceScopeId,
        generation: &str,
        policy: (AutonomyTier, SessionGrantBucket),
    ) -> bool {
        let (tier, bucket) = policy;
        self.grant_bucket == Some(bucket)
            && self.generation.as_deref() == Some(generation)
            && self.entry.workspace_scope_id.as_ref() == Some(scope)
            && self.entry.bot_id.as_ref() == Some(&turn.bot_id)
            && self.turn.bot_id == turn.bot_id
            && !turn.backend_id.as_str().is_empty()
            && self.turn.backend_id == turn.backend_id
            && matches!(
                &self.entry.detail,
                NeedsYouDetail::ToolApproval { session_id, approval_id, tier: tr, .. }
                    if session_id == session && approval_id.as_str() == id && *tr == tier
            )
    }
}

pub(in crate::transport::wire::turns::live) fn find_reusable_session_grant(
    db: &Connection,
    session_id: &SessionId,
    turn: &TurnSummary,
    scope_id: &WorkspaceScopeId,
    generation: &str,
    tier: AutonomyTier,
    bucket: SessionGrantBucket,
) -> Result<Option<ToolApprovalId>> {
    let session = SessionSummary::get(db, session_id)?;
    if session.archived
        || session.workspace.scope_id() != Some(scope_id)
        || workspace::generation(db, scope_id)? != generation
        || approval::tier(approval::turn_mode(
            db,
            session_id,
            &Bot::get(db, &turn.bot_id)?,
            Some((&turn.backend_id, &turn.model_id)),
        )?) != tier
    {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT id, body, resolution FROM tool_approvals
         WHERE session=? AND scope=? AND reusable=1 AND resolution IS NOT NULL
         ORDER BY rowid DESC",
    )?;
    for row in stmt.query_map(params![session_id.as_str(), scope_id.as_str()], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (raw_id, raw_body, raw_res) = row?;
        let Ok(ToolApprovalResolution::ApprovedSession) = serde_json::from_str(&raw_res) else {
            continue;
        };
        let Ok(t) = decode::<LiveTicket>(raw_body) else {
            continue;
        };
        if t.matches_grant(
            &raw_id,
            session_id,
            turn,
            scope_id,
            generation,
            (tier, bucket),
        ) {
            return Ok(Some(ToolApprovalId::from(raw_id)));
        }
    }
    Ok(None)
}

pub(in crate::transport::wire::turns::live) fn publish_reused_session_grant(
    rt: &Runtime,
    spec: &ApprovalRequestSpec<'_>,
    call_id: String,
    approval_id: ToolApprovalId,
) -> ToolReceiptSummary {
    let target_bounded = truncate_utf8(spec.receipt_target.as_deref().unwrap_or(spec.target), 512);
    let receipt = ToolReceiptSummary {
        call_id,
        tool_name: spec.tool_name.to_owned(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: ToolExecutionStatus::Running,
        summary: format!("{} approved (session)", spec.tool_name),
        digest: None,
        affected_target: Some(target_bounded.clone()),
        payload: Some(ToolReceiptPayload::Approval {
            approval_id,
            tool_name: spec.tool_name.to_owned(),
            target: target_bounded,
            tier: spec.tier,
            requires_host_approval_receipt: spec.requires_host_approval_receipt,
            resolution: Some(ToolApprovalResolution::ApprovedSession),
            guardian_verdict: spec.guardian.as_ref().map(|g| g.verdict),
            guardian_source: spec.guardian.as_ref().map(|g| g.source),
            guardian_risk_note: spec.guardian.as_ref().map(|g| g.risk_note.clone()),
        }),
    };
    let a = spec.active.clone();
    let r = receipt.clone();
    let _ = rt.store.db.write(move |db| a.publish_tool(db, r, None));
    rt.changes.notify();
    receipt
}

fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_owned()
    } else {
        s[..s.floor_char_boundary(max)].to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ticket(
        session_id: &SessionId,
        turn_id: &TurnId,
        approval_id: &str,
        call: &str,
        tool_name: &str,
        target: &str,
        guardian: Option<StoredGuardian>,
    ) -> LiveTicket {
        LiveTicket {
            receipt_target: None,
            entry: NeedsYouEntry {
                item_id: fresh().into(),
                title: "Tool permission".into(),
                summary: format!("{tool_name} — {target}"),
                severity: NeedsYouSeverity::Medium,
                workspace_scope_id: None,
                bot_id: Some(BotId::new("bot-1")),
                detail: NeedsYouDetail::ToolApproval {
                    session_id: session_id.clone(),
                    turn_id: Some(turn_id.clone()),
                    approval_id: approval_id.into(),
                    tool_name: tool_name.into(),
                    target: target.into(),
                    tier: AutonomyTier::L1,
                    requires_host_approval_receipt: true,
                },
                requires_host_approval_receipt: true,
                rev: 1.into(),
                created_at_ms: SafeU64::ZERO,
            },
            generation: None,
            turn: TurnSummary {
                turn_id: turn_id.clone(),
                bot_id: BotId::new("bot-1"),
                state: TurnState::Streaming,
                attempt_epoch: 1.into(),
                backend_id: BackendId::new("agy"),
                model_id: "neon".into(),
                started_at_ms: SafeU64::ZERO,
                finished_at_ms: None,
            },
            args: [1; 32],
            subject: [2; 32],
            call: call.into(),
            mcp_min_autonomy: None,
            guardian,
            grant_bucket: None,
        }
    }

    type TestRes = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn inv_v410_sec7_07_grant_is_bound_to_the_dispatch() -> TestRes {
        let sid = SessionId::new("s");
        let scope = WorkspaceScopeId::new("w");
        let bucket = SessionGrantBucket::WorkspaceSafeCommand;
        let mut t = sample_ticket(&sid, &TurnId::new("t"), "a", "c", "run_shell", "ls", None);
        t.entry.workspace_scope_id = Some(scope.clone());
        t.generation = Some("g".into());
        t.grant_bucket = Some(bucket);
        let mut next = t.turn.clone();
        next.turn_id = TurnId::new("next");
        let accepts =
            |s: &SessionId, turn: &TurnSummary, w: &WorkspaceScopeId, generation: &str, tier, b| {
                t.matches_grant("a", s, turn, w, generation, (tier, b))
            };
        use AutonomyTier::{L1, L2};
        assert!(accepts(&sid, &next, &scope, "g", L1, bucket));
        assert!(!accepts(
            &SessionId::new("x"),
            &next,
            &scope,
            "g",
            L1,
            bucket
        ));
        assert!(!accepts(
            &sid,
            &next,
            &WorkspaceScopeId::new("x"),
            "g",
            L1,
            bucket
        ));
        assert!(!accepts(&sid, &next, &scope, "other", L1, bucket));
        assert!(!accepts(&sid, &next, &scope, "g", L2, bucket));
        assert!(!accepts(
            &sid,
            &next,
            &scope,
            "g",
            L1,
            SessionGrantBucket::WorkspaceWriteNonDestructive
        ));
        next.bot_id = BotId::new("other");
        assert!(!accepts(&sid, &next, &scope, "g", L1, bucket));
        next.bot_id = t.turn.bot_id.clone();
        next.backend_id = BackendId::new("codex");
        assert!(!accepts(&sid, &next, &scope, "g", L1, bucket));
        let mut legacy = serde_json::to_value(&t)?;
        legacy["turn"]
            .as_object_mut()
            .ok_or("turn")?
            .remove("backend_id");
        assert!(serde_json::from_value::<LiveTicket>(legacy).is_err());
        Ok(())
    }

    #[test]
    fn legacy_live_ticket_without_guardian_deserializes_cleanly() -> TestRes {
        let sid = SessionId::new("s-legacy");
        let tid = TurnId::new("t-legacy");
        let ticket = sample_ticket(
            &sid,
            &tid,
            "ap-legacy",
            "call-legacy",
            "native_write",
            "a.rs",
            None,
        );
        let mut val = serde_json::to_value(&ticket)?;
        val.as_object_mut()
            .ok_or("ticket JSON is not an object")?
            .remove("guardian");
        let raw = serde_json::to_string(&val)?;
        assert!(!raw.contains("\"guardian\""));

        let decoded: LiveTicket = decode(raw)?;
        assert!(decoded.guardian.is_none());
        let receipt = build_settled_receipt(&decoded, ToolApprovalResolution::ApprovedOnce)
            .ok_or("missing settled receipt")?;
        assert_eq!(receipt.call_id, "call-legacy");
        assert_eq!(receipt.status, ToolExecutionStatus::Running);
        assert_eq!(receipt.summary, "native_write approved");
        match receipt.payload {
            Some(ToolReceiptPayload::Approval {
                resolution,
                guardian_verdict,
                guardian_source,
                guardian_risk_note,
                ..
            }) => {
                assert_eq!(resolution, Some(ToolApprovalResolution::ApprovedOnce));
                assert!(guardian_verdict.is_none());
                assert!(guardian_source.is_none());
                assert!(guardian_risk_note.is_none());
            }
            other => return Err(format!("unexpected payload: {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn fix15_legacy_command_never_replays_authorization_text() -> TestRes {
        let ticket = sample_ticket(
            &SessionId::new("s"),
            &TurnId::new("t"),
            "ap",
            "call",
            "native_command",
            "cat /Volumes/QA Drive/private",
            None,
        );
        let rejected =
            build_settled_receipt(&ticket, ToolApprovalResolution::Rejected).ok_or("receipt")?;
        assert!(!serde_json::to_string(&rejected)?.contains("QA Drive"));
        Ok(())
    }

    #[test]
    fn v42_real_failure_is_terminal_after_an_approval() -> TestRes {
        let sample = sample_ticket(
            &SessionId::new("s"),
            &TurnId::new("t"),
            "ap",
            "call",
            "native_write",
            "a.rs",
            None,
        );
        let pending = build_settled_receipt(&sample, ToolApprovalResolution::ApprovedOnce)
            .ok_or("approval")?;
        assert_eq!(pending.status, ToolExecutionStatus::Running);
        let mut failed = pending.clone();
        failed.status = ToolExecutionStatus::Failed;
        failed.digest = Some("settled".into());
        let mut stale = pending.clone();
        stale.status = ToolExecutionStatus::Committed;
        for lane in [None, Some(stale.clone()), Some(pending.clone())] {
            let merged = super::super::super::merge_emitted_and_settled(
                vec![pending.clone(), failed.clone()],
                vec![stale.clone()],
                lane,
            );
            assert_eq!(merged, vec![failed.clone()]);
        }
        Ok(())
    }

    #[test]
    fn settled_receipts_for_turn_preserves_rowid_order_and_matches_resolve_builder() -> TestRes {
        let db = Connection::open_in_memory()?;
        approval::init(&db)?;
        let sid = SessionId::new("s-1");
        let tid = TurnId::new("t-1");
        let other_tid = TurnId::new("t-other");
        let g = |note: &str| {
            Some(StoredGuardian {
                verdict: GuardianVerdictKind::EscalateNeedsYou,
                source: GuardianReviewSource::DeterministicRule,
                risk_note: note.into(),
            })
        };
        let t1 = sample_ticket(
            &sid,
            &tid,
            "a1",
            "c1",
            "native_write",
            "index.html",
            g("edit note"),
        );
        let t_pending = sample_ticket(&sid, &tid, "a2", "c2", "native_command", "ls", g("pending"));
        let t_other = sample_ticket(
            &sid,
            &other_tid,
            "a3",
            "c3",
            "native_write",
            "x.rs",
            g("other"),
        );
        let t_sup = sample_ticket(&sid, &tid, "a4", "c4", "propose_plan", "plan", None);
        let t5 = sample_ticket(
            &sid,
            &tid,
            "a5",
            "c5",
            "native_command",
            "cargo test",
            g("sess note"),
        );
        let t6 = sample_ticket(
            &sid,
            &tid,
            "a6",
            "c6",
            "native_command",
            "rm -rf /",
            g("rej note"),
        );

        let ins = |id: &str, tk: &LiveTicket, res: Option<&str>| -> TestRes {
            db.execute(
                "INSERT INTO tool_approvals(id,session,scope,body,resolution,reusable) VALUES(?,?,NULL,?,?,0)",
                params![id, sid.as_str(), json(tk)?, res],
            )?;
            Ok(())
        };
        let r_once = json(&ToolApprovalResolution::ApprovedOnce)?;
        let r_sess = json(&ToolApprovalResolution::ApprovedSession)?;
        let r_rej = json(&ToolApprovalResolution::Rejected)?;
        ins("a1", &t1, Some(&r_once))?;
        ins("a2", &t_pending, None)?;
        ins("a3", &t_other, Some(&r_once))?;
        ins("a4", &t_sup, Some("\"superseded\""))?;
        ins("a5", &t5, Some(&r_sess))?;
        ins("a6", &t6, Some(&r_rej))?;

        let got = settled_receipts_for_turn(&db, &sid, &tid)?;
        let expected = vec![
            build_settled_receipt(&t1, ToolApprovalResolution::ApprovedOnce).ok_or("r1")?,
            build_settled_receipt(&t5, ToolApprovalResolution::ApprovedSession).ok_or("r5")?,
            build_settled_receipt(&t6, ToolApprovalResolution::Rejected).ok_or("r6")?,
        ];
        assert_eq!(got.len(), 3);
        assert_eq!(
            serde_json::to_string(&got)?,
            serde_json::to_string(&expected)?
        );
        assert_eq!(got[0].status, ToolExecutionStatus::Running);
        assert_eq!(got[1].status, ToolExecutionStatus::Running);
        assert_eq!(got[2].status, ToolExecutionStatus::Failed);
        Ok(())
    }
}
