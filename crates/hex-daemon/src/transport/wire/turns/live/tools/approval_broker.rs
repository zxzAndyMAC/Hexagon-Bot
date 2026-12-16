//! In-memory approval broker bridging live DirectLlm coding tools (`apply_patch`,
//! `run_shell`) with `CommandRequest::ResolveToolApproval` and `tool_approvals`.

use super::super::*;
use rusqlite::params;
use std::sync::{Arc, Mutex, mpsc};

/// Stored JSON shape compatible with `turns::approval::entries` (`ListNeedsYou`) and
/// `turns::approval::cancel_turn` so live coding-tool approvals unify cleanly.
#[derive(Serialize, Deserialize)]
struct LiveTicket {
    entry: NeedsYouEntry,
    generation: Option<String>,
    turn: TurnSummary,
    args: [u8; 32],
    subject: [u8; 32],
    call: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_min_autonomy: Option<AutonomyTier>,
}

struct PendingWaiter {
    session_id: SessionId,
    turn_id: TurnId,
    tool_name: String,
    target: String,
    call_id: String,
    tier: AutonomyTier,
    requires_host_approval_receipt: bool,
    guardian: Option<guardian::GuardianAnnotation>,
    tx: Option<mpsc::SyncSender<ToolApprovalResolution>>,
}

#[derive(Clone, Default)]
pub(in crate::transport::wire::turns) struct ApprovalBroker {
    pending: Arc<Mutex<HashMap<ToolApprovalId, PendingWaiter>>>,
}

pub(in crate::transport::wire::turns::live) struct ApprovalRequestSpec<'a> {
    pub active: &'a Active,
    pub scope_id: Option<&'a WorkspaceScopeId>,
    pub generation: Option<&'a str>,
    pub call_id: &'a str,
    pub tool_name: &'a str,
    pub target: &'a str,
    pub tier: AutonomyTier,
    pub requires_host_approval_receipt: bool,
    pub high_severity: bool,
    pub guardian: Option<guardian::GuardianAnnotation>,
    pub mcp_min_autonomy: Option<AutonomyTier>,
}

impl ApprovalBroker {
    pub(in crate::transport::wire::turns::live) fn register(
        &self,
        rt: &Runtime,
        spec: ApprovalRequestSpec<'_>,
    ) -> Result<(ToolApprovalId, mpsc::Receiver<ToolApprovalResolution>)> {
        let approval_id: ToolApprovalId = fresh().into();
        let target_bounded = truncate_utf8(spec.target, 512);
        let summary = format!("{} — {}", spec.tool_name, target_bounded);
        let entry = NeedsYouEntry {
            item_id: fresh().into(),
            title: "Tool permission".into(),
            summary: summary.clone(),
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
        let receipt = ToolReceiptSummary {
            call_id: spec.call_id.to_owned(),
            tool_name: spec.tool_name.to_owned(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Running,
            summary,
            digest: None,
            affected_target: Some(target_bounded.clone()),
            payload: Some(ToolReceiptPayload::Approval {
                approval_id: approval_id.clone(),
                tool_name: spec.tool_name.to_owned(),
                target: target_bounded.clone(),
                tier: spec.tier,
                requires_host_approval_receipt: spec.requires_host_approval_receipt,
                resolution: None,
                guardian_verdict: spec.guardian.as_ref().map(|g| g.verdict),
                guardian_source: spec.guardian.as_ref().map(|g| g.source),
                guardian_risk_note: spec.guardian.as_ref().map(|g| g.risk_note.clone()),
            }),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self.pending.lock().map_err(|_| Error::Stopped)?;
            map.insert(
                approval_id.clone(),
                PendingWaiter {
                    session_id: spec.active.session_id.clone(),
                    turn_id: spec.active.turn_id.clone(),
                    tool_name: spec.tool_name.to_owned(),
                    target: target_bounded.clone(),
                    call_id: spec.call_id.to_owned(),
                    tier: spec.tier,
                    requires_host_approval_receipt: spec.requires_host_approval_receipt,
                    guardian: spec.guardian,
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
        let db_res = rt.store.db.write(move |db| {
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
                generation,
                turn: active.summary.clone(),
                args,
                subject,
                call: call_id,
                mcp_min_autonomy,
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
            return Err(err);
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
        let (tid, tool_name, target, call_id, tier, req_host_receipt, guardian) = {
            let map = self.pending.lock().map_err(|_| Error::Stopped)?;
            let Some(entry) = map.get(approval_id) else {
                return Ok(None);
            };
            if entry.session_id != *session_id {
                return Err(Error::Denied);
            }
            (
                entry.turn_id.clone(),
                entry.tool_name.clone(),
                entry.target.clone(),
                entry.call_id.clone(),
                entry.tier,
                entry.requires_host_approval_receipt,
                entry.guardian.clone(),
            )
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
        let ack = k.store.db.write(move |db| {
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
            let updated = db.execute(
                "UPDATE tool_approvals SET resolution=?,reusable=? WHERE id=? AND resolution IS NULL",
                params![json(&res)?, reusable, aid.as_str()],
            )?;
            require(updated == 1)?;
            w3_bots::refresh_pending(db, &sid)?;
            if let Ok(active) = Active::get(db, &tid) {
                let status = if res == ToolApprovalResolution::Rejected {
                    ToolExecutionStatus::Failed
                } else {
                    ToolExecutionStatus::Committed
                };
                let receipt = ToolReceiptSummary {
                    call_id,
                    tool_name: tool_name.clone(),
                    tier: ToolExecutionTier::WriteOrCommandCard,
                    status,
                    summary: if res == ToolApprovalResolution::Rejected {
                        "User denied tool execution".into()
                    } else {
                        format!("{tool_name} approved")
                    },
                    digest: None,
                    affected_target: Some(target.clone()),
                    payload: Some(ToolReceiptPayload::Approval {
                        approval_id: aid.clone(),
                        tool_name,
                        target,
                        tier,
                        requires_host_approval_receipt: db_req_host,
                        resolution: Some(res),
                        guardian_verdict: guardian.as_ref().map(|g| g.verdict),
                        guardian_source: guardian.as_ref().map(|g| g.source),
                        guardian_risk_note: guardian.as_ref().map(|g| g.risk_note.clone()),
                    }),
                };
                let _ = active.publish_tool(db, receipt, None);
            }
            Ok(A::ToolApprovalResolved {
                session_id: sid,
                approval_id: aid,
                resolution: res,
                resolved_at_ms: now()?,
            })
        })?;
        let waiter = self
            .pending
            .lock()
            .ok()
            .and_then(|mut map| map.remove(approval_id));
        if let Some(mut w) = waiter
            && let Some(tx) = w.tx.take()
        {
            let _ = tx.send(res);
        }
        k.changes.notify();
        Ok(Some(ack))
    }

    pub(in crate::transport::wire::turns) fn cancel_turn(&self, turn_id: &TurnId) {
        if let Ok(mut map) = self.pending.lock() {
            map.retain(|_, w| w.turn_id != *turn_id);
        }
    }

    pub(in crate::transport::wire::turns) fn remove(&self, approval_id: &ToolApprovalId) {
        if let Ok(mut map) = self.pending.lock() {
            map.remove(approval_id);
        }
    }

    pub(in crate::transport::wire::turns) fn has_pending_for_turn(&self, turn_id: &TurnId) -> bool {
        self.pending
            .lock()
            .is_ok_and(|map| map.values().any(|w| w.turn_id == *turn_id))
    }
}

fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_owned()
    } else {
        s[..s.floor_char_boundary(max)].to_owned()
    }
}
