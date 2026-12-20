//! Reusable `plan_update_step` tool (`P0-6`, `INV-ADE-24`) shared by DirectLlm and
//! B3/B4 local ADE MCP Server.
//!
//! Enforces session & workspace ownership, approved-plan verification, honest non-empty
//! completion evidence (never fabricating `"verified"`), version/digest CAS via `w3_plans`,
//! idempotent step transitions, and ONE atomic single-writer SQLite transaction syncing
//! plan state, version/epoch, approved plan anchor, and tool receipt (`INV-ADE-19, 24`).

use super::{ToolExecCtx, redactor_with_canary, sanitize_for_model};
use crate::{Error, Result};
use hex_agent::live::ToolCallExecution;
use hex_core::{
    Revision,
    plan_anchor::{MAX_PLAN_ANCHOR_BYTES, PlanCard, PlanError, PlanStep, PlanVersion},
};
use hex_protocol::{
    ErrorCode, ProposedPlanCard, ProposedPlanId, ProposedPlanStatus, SafeU64, SessionId,
    SessionSummary, ToolExecutionStatus, ToolExecutionTier, ToolReceiptSummary, WorkspaceScopeId,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub const TOOL_PLAN_UPDATE_STEP: &str = "plan_update_step";
const MAX_EVIDENCE_BYTES: usize = 1_024;
const ANCHOR_RECORD_KIND: &str = "ApprovedPlanAnchor";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStepUpdateArgs {
    pub plan_id: String,
    pub step_id: String,
    pub completed: bool,
    #[serde(default)]
    pub evidence_summary: Option<String>,
    #[serde(default)]
    pub expected_version: Option<u64>,
    #[serde(default)]
    pub expected_plan_digest: Option<String>,
}

/// Host-verified request for `update_plan_step`.
#[derive(Clone, Debug)]
pub struct PlanStepUpdateRequest {
    pub session_id: SessionId,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub plan_id: ProposedPlanId,
    pub step_id: String,
    pub completed: bool,
    pub evidence_summary: Option<String>,
    pub expected_version: Option<u64>,
    pub expected_plan_digest: Option<String>,
}

/// Committed result of updating a step on an approved `ProposedPlanCard`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStepUpdateResult {
    pub plan_id: ProposedPlanId,
    pub step_id: String,
    pub completed: bool,
    pub changed: bool,
    pub version: u64,
    pub plan_digest: String,
    pub completed_steps: usize,
    pub total_steps: usize,
    pub anchor_preview: String,
}

pub fn parse_plan_update_args(args: &Value) -> std::result::Result<PlanStepUpdateArgs, String> {
    let parsed: PlanStepUpdateArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid plan_update_step arguments".to_owned())?;
    if parsed.plan_id.trim().is_empty()
        || parsed.plan_id.len() > 128
        || parsed.step_id.trim().is_empty()
        || parsed.step_id.len() > 128
    {
        return Err("Invalid plan_id or step_id".to_owned());
    }
    Ok(parsed)
}

/// Atomically verifies ownership, approval, honest evidence, and version/digest CAS, then
/// updates `w3_plans` and the persisted `ApprovedPlanAnchor` inside the caller's single
/// SQLite transaction (`P0-6`, `INV-ADE-19`, `INV-ADE-24`).
pub fn update_plan_step(
    db: &Connection,
    req: &PlanStepUpdateRequest,
    secret: &[u8],
) -> Result<PlanStepUpdateResult> {
    let session_body: String = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [req.session_id.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Rpc(ErrorCode::NotFound))?;
    let mut session: SessionSummary =
        serde_json::from_str(&session_body).map_err(|_| Error::Invalid)?;
    let session_scope = session.workspace.scope_id().cloned();
    if let (Some(req_ws), Some(sess_ws)) = (&req.workspace_scope_id, &session_scope)
        && req_ws != sess_ws
    {
        return Err(Error::Denied);
    }

    let row: Option<(i64, Option<String>, String)> = db
        .query_row(
            "SELECT epoch, generation, body FROM w3_plans WHERE session=? AND plan=?",
            params![req.session_id.as_str(), req.plan_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (epoch_i64, _gen, body_json) = row.ok_or(Error::Denied)?;
    let mut card: ProposedPlanCard =
        serde_json::from_str(&body_json).map_err(|_| Error::Invalid)?;

    if card.session_id != req.session_id || card.plan_id != req.plan_id {
        return Err(Error::Denied);
    }
    if card.status != ProposedPlanStatus::Approved {
        return Err(Error::Denied);
    }
    if let (Some(plan_ws), Some(expected_ws)) = (
        &card.workspace_scope_id,
        req.workspace_scope_id.as_ref().or(session_scope.as_ref()),
    ) && plan_ws != expected_ws
    {
        return Err(Error::Denied);
    }

    let current_ver = u64::try_from(epoch_i64.max(1)).map_err(|_| Error::Invalid)?;
    let current_digest = plan_state_digest(current_ver, &body_json);
    if let Some(expected) = req.expected_version
        && expected != current_ver
    {
        return Err(Error::Stale);
    }
    if let Some(expected_dig) = req.expected_plan_digest.as_deref()
        && expected_dig != current_digest
    {
        return Err(Error::Stale);
    }

    // Honest evidence gate (`INV-ADE-24`): NEVER fabricate "verified" when evidence is missing!
    let redactor = redactor_with_canary(secret);
    let supplied = req
        .evidence_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_evidence = match (req.completed, supplied) {
        (_, Some(ev)) => ev,
        (true, None) => return Err(Error::Invalid),
        (false, None) => "reopened",
    };
    let clean_evidence = sanitize_evidence(raw_evidence, &redactor)?;
    let scope_str = card
        .workspace_scope_id
        .as_ref()
        .or(session_scope.as_ref())
        .map_or("session", |s| s.as_str());
    let expected_ver = PlanVersion {
        scope_id: scope_str,
        session_id: card.session_id.as_str(),
        plan_id: card.plan_id.as_str(),
        revision: Revision::new(current_ver),
    };
    // Preserve real existing evidence verbatim (never synthesize "verified" for prior steps!).
    let mut existing_evidences: Vec<Option<String>> = Vec::with_capacity(card.steps.len());
    for step in &card.steps {
        let ev = step
            .evidence_summary
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(|raw| sanitize_evidence(raw, &redactor))
            .transpose()?;
        existing_evidences.push(ev);
    }
    let plan_steps: Vec<PlanStep<'_>> = card
        .steps
        .iter()
        .zip(existing_evidences.iter())
        .map(|(s, ev)| PlanStep {
            step_id: s.step_id.as_str(),
            summary: s.summary.as_str(),
            completed: s.completed,
            evidence: ev.as_deref(),
        })
        .collect();
    let mut anchor_card = PlanCard {
        version: expected_ver,
        approved: true,
        title: card.title.as_str(),
        steps: plan_steps,
    };

    let changed = anchor_card
        .update_step(expected_ver, &req.step_id, req.completed, &clean_evidence)
        .map_err(map_plan_error)?;
    let new_ver = anchor_card.version.revision.get();
    let anchor_preview = anchor_card
        .anchor(anchor_card.version, MAX_PLAN_ANCHOR_BYTES)
        .map_err(map_plan_error)?
        .text()
        .to_owned();
    drop(anchor_card);

    let final_digest = if changed {
        let Some(step) = card.steps.iter_mut().find(|s| s.step_id == req.step_id) else {
            return Err(Error::Invalid);
        };
        step.completed = req.completed;
        step.evidence_summary = Some(clean_evidence);
        card.updated_at_ms = now_ms()?;
        let next_body = serde_json::to_string(&card).map_err(|_| Error::Invalid)?;
        if next_body.len() > 8192 {
            return Err(Error::Invalid);
        }
        let next_epoch = i64::try_from(new_ver).map_err(|_| Error::Invalid)?;
        let updated = db.execute(
            "UPDATE w3_plans SET epoch=?, body=? WHERE plan=? AND session=? AND epoch=?",
            params![
                next_epoch,
                next_body,
                req.plan_id.as_str(),
                req.session_id.as_str(),
                epoch_i64
            ],
        )?;
        if updated != 1 {
            return Err(Error::Stale);
        }
        let next_digest = plan_state_digest(new_ver, &next_body);
        let anchor_record = serde_json::to_string(&json!({
            "plan_id": req.plan_id,
            "session_id": req.session_id,
            "version": new_ver,
            "plan_digest": next_digest,
            "anchor_text": anchor_preview,
        }))
        .map_err(|_| Error::Invalid)?;
        db.execute(
            "INSERT INTO wire_records(kind, id, body) VALUES(?, ?, ?) \
             ON CONFLICT(kind, id) DO UPDATE SET body=excluded.body",
            params![ANCHOR_RECORD_KIND, req.plan_id.as_str(), anchor_record],
        )?;
        // Advance canonical session revision & invalidate stale speculative compaction
        // inside the SAME transaction (`INV-ADE-24`): in-flight speculative jobs or
        // cached candidates captured at the old revision see `last_seq` drift and write 0 rows.
        let next_seq = session.last_seq.checked_add(1).ok_or(Error::Invalid)?;
        session.last_seq = next_seq;
        session.updated_at_ms = card.updated_at_ms;
        let next_session = serde_json::to_string(&session).map_err(|_| Error::Invalid)?;
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![next_session, req.session_id.as_str()],
        )?;
        if db.table_exists(None, "wire_timeline")? {
            let notice = hex_protocol::TimelineEntry {
                seq: next_seq,
                session_id: req.session_id.clone(),
                timestamp_ms: card.updated_at_ms,
                kind: hex_protocol::TimelineEntryKind::SystemNotice {
                    code: None,
                    message: format!("Plan {} step {} -> v{new_ver}", req.plan_id, req.step_id),
                    severity: hex_protocol::NoticeSeverity::Info,
                },
            };
            let notice_body = serde_json::to_string(&notice).map_err(|_| Error::Invalid)?;
            db.execute(
                "INSERT INTO wire_timeline(session, seq, body) VALUES(?, ?, ?)",
                params![req.session_id.as_str(), next_seq.get() as i64, notice_body],
            )?;
        }
        if db.table_exists(None, "speculative_compactions")? {
            crate::transport::wire::context::speculative::invalidate_session(db, &req.session_id)?;
        }
        if db.table_exists(None, "daemon_outbox")? {
            db.execute(
                "DELETE FROM daemon_outbox \
                 WHERE lane='speculative_compact' AND session_id=? AND state='queued'",
                [req.session_id.as_str()],
            )?;
        }
        next_digest
    } else {
        current_digest
    };

    let completed_steps = card.steps.iter().filter(|s| s.completed).count();
    let total_steps = card.steps.len();

    Ok(PlanStepUpdateResult {
        plan_id: req.plan_id.clone(),
        step_id: req.step_id.clone(),
        completed: req.completed,
        changed,
        version: new_ver,
        plan_digest: final_digest,
        completed_steps,
        total_steps,
        anchor_preview,
    })
}

/// Executes `update_plan_step` AND publishes its `ToolReceiptSummary` inside ONE
/// single-writer SQLite transaction so any receipt write failure rolls back plan,
/// anchor, session revision, and speculative invalidation atomically (`INV-ADE-24`).
pub(super) fn commit_plan_step_with_receipt(
    db: &Connection,
    active: &super::super::super::Active,
    call_id: String,
    req: &PlanStepUpdateRequest,
    secret: &[u8],
) -> Result<PlanStepUpdateResult> {
    let out = update_plan_step(db, req, secret)?;
    let target = format!("{}:{}", req.plan_id, req.step_id);
    let receipt = ToolReceiptSummary {
        call_id,
        tool_name: TOOL_PLAN_UPDATE_STEP.into(),
        tier: ToolExecutionTier::ReadChip,
        status: ToolExecutionStatus::Committed,
        summary: format!("plan_update_step {target} v{}", out.version),
        digest: Some(hex_protocol::Sha256Hex::new(out.plan_digest.clone())),
        affected_target: Some(target),
        payload: None,
    };
    active.publish_tool(db, receipt, None)?;
    Ok(out)
}

pub(super) fn execute_plan_update_step(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    args: &Value,
) -> ToolCallExecution {
    let parsed = match parse_plan_update_args(args) {
        Ok(p) => p,
        Err(content) => {
            return ToolCallExecution {
                content,
                is_error: true,
            };
        }
    };
    let req = PlanStepUpdateRequest {
        session_id: ctx.active.session_id.clone(),
        workspace_scope_id: Some(ctx.root.scope.clone()),
        plan_id: ProposedPlanId::new(parsed.plan_id.clone()),
        step_id: parsed.step_id.clone(),
        completed: parsed.completed,
        evidence_summary: parsed.evidence_summary.clone(),
        expected_version: parsed.expected_version,
        expected_plan_digest: parsed.expected_plan_digest.clone(),
    };
    let secret = ctx.secret.to_vec();
    let active = ctx.active.clone();
    let call_id_owned = call_id.to_owned();

    let tx_res =
        ctx.rt.store.db.write(move |db| {
            commit_plan_step_with_receipt(db, &active, call_id_owned, &req, &secret)
        });
    ctx.rt.changes.notify();

    match tx_res {
        Ok(out) => {
            let content = serde_json::to_string(&json!({
                "plan_id": out.plan_id,
                "step_id": out.step_id,
                "completed": out.completed,
                "changed": out.changed,
                "version": out.version,
                "plan_digest": out.plan_digest,
                "progress": format!("{}/{}", out.completed_steps, out.total_steps),
                "anchor_preview": out.anchor_preview,
            }))
            .unwrap_or_else(|_| "{}".to_owned());
            ToolCallExecution {
                content: sanitize_for_model(&content, ctx.secret),
                is_error: false,
            }
        }
        Err(err) => ToolCallExecution {
            content: sanitize_for_model(&format!("plan_update_step rejected: {err}"), ctx.secret),
            is_error: true,
        },
    }
}

fn plan_state_digest(version: u64, body_json: &str) -> String {
    hex_core::sha256(format!("v{version}:{body_json}").as_bytes()).to_hex()
}

fn sanitize_evidence(raw: &str, redactor: &hex_core::SecretRedactor) -> Result<String> {
    let cleaned = if redactor.inspect(raw).is_ok() {
        raw.to_owned()
    } else {
        let r = redactor.redact_for_diagnostic(raw);
        if redactor.inspect(&r).is_ok() {
            r
        } else {
            "[REDACTED]".to_owned()
        }
    };
    let no_ctrl: String = cleaned
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = no_ctrl.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid);
    }
    let bounded = if trimmed.len() <= MAX_EVIDENCE_BYTES {
        trimmed.to_owned()
    } else {
        trimmed[..trimmed.floor_char_boundary(MAX_EVIDENCE_BYTES)].to_owned()
    };
    if redactor.inspect(&bounded).is_err() {
        return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked));
    }
    Ok(bounded)
}

fn map_plan_error(err: PlanError) -> Error {
    match err {
        PlanError::Unapproved => Error::Denied,
        PlanError::Stale => Error::Stale,
        PlanError::Invalid | PlanError::InvalidEvidence | PlanError::InsufficientBudget => {
            Error::Invalid
        }
    }
}

fn now_ms() -> Result<SafeU64> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis() as u64;
    SafeU64::new(ms).map_err(|_| Error::Invalid)
}
