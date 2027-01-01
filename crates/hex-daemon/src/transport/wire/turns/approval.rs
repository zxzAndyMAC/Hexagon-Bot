use super::*;
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
struct Ticket {
    entry: NeedsYouEntry,
    generation: Option<String>,
    turn: TurnSummary,
    args: [u8; 32],
    subject: [u8; 32],
    call: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_min_autonomy: Option<AutonomyTier>,
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tool_approvals(
        id TEXT PRIMARY KEY,session TEXT NOT NULL,scope TEXT,body TEXT NOT NULL,
        resolution TEXT, reusable INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS tool_pending ON tool_approvals(resolution,session);",
    )?;
    live::guardian::init(db)?;
    Ok(())
}

pub(in crate::transport::wire) fn clear_permissions(
    db: &Connection,
    id: Option<&SessionId>,
) -> Result<()> {
    expire(db, id.map(std::slice::from_ref), None, BTreeSet::new())
}

pub(in crate::transport::wire) fn bot_changed(db: &Connection, id: &BotId) -> Result<()> {
    expire(db, None, Some(std::slice::from_ref(id)), BTreeSet::new())
}

pub(in crate::transport::wire) fn expire(
    db: &Connection,
    sessions: Option<&[SessionId]>,
    bots: Option<&[BotId]>,
    mut affected: BTreeSet<SessionId>,
) -> Result<()> {
    let sessions = sessions.map(|ids| json(&ids)).transpose()?;
    let bots = bots.map(|ids| json(&ids)).transpose()?;
    let filter = [sessions.as_deref(), bots.as_deref()];
    let mut pending = db.prepare(
        "DELETE FROM tool_approvals WHERE resolution IS NULL
           AND (?1 IS NULL OR session IN (SELECT value FROM json_each(?1)))
           AND (?2 IS NULL OR json_extract(body,'$.entry.bot_id') IN (SELECT value FROM json_each(?2)))
         RETURNING session, body",
    )?;
    for row in pending.query_map(filter, |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (session, raw) = row?;
        let sid = SessionId::new(session);
        live::tools::approval_broker::publish_closed(db, &sid, raw)?;
        affected.insert(sid);
    }
    db.execute(
        "UPDATE tool_approvals SET reusable=0 WHERE reusable=1
           AND (?1 IS NULL OR session IN (SELECT value FROM json_each(?1)))
           AND (?2 IS NULL OR json_extract(body,'$.entry.bot_id') IN (SELECT value FROM json_each(?2)))",
        filter,
    )?;
    for id in affected {
        w3_bots::refresh_pending(db, &id)?;
    }
    Ok(())
}

pub(super) fn cancel_turn(db: &Connection, a: &Active) -> Result<()> {
    let removed = db.execute(
        "DELETE FROM tool_approvals WHERE resolution IS NULL AND session=?
           AND json_extract(body,'$.turn.turn_id')=?",
        [a.session_id.as_str(), a.turn_id.as_str()],
    )?;
    if removed != 0 {
        w3_bots::refresh_pending(db, &a.session_id)?;
    }
    Ok(())
}

fn get(db: &Connection, id: &ToolApprovalId) -> Result<Ticket> {
    let raw = db
        .query_row(
            "SELECT body FROM tool_approvals WHERE id=? AND resolution IS NULL",
            [id.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Stale)?;
    let t: Ticket = decode(raw)?;
    let NeedsYouDetail::ToolApproval {
        session_id,
        approval_id,
        turn_id,
        ..
    } = &t.entry.detail
    else {
        return Err(Error::Invalid);
    };
    // A cancellation may still be draining a transport before its final write.
    admission::open(db, &admission::owner_key(&t.turn.turn_id, false))?;
    let s = SessionSummary::get(db, session_id)?;
    require(
        approval_id == id
            && turn_id.as_ref() == Some(&t.turn.turn_id)
            && s.workspace.scope_id() == t.entry.workspace_scope_id.as_ref(),
    )?;
    t.validate(db, &s)?;
    Ok(t)
}

pub(in crate::transport::wire) fn pending_tool(
    db: &Connection,
    id: &ToolApprovalId,
) -> Result<(NeedsYouEntry, [u8; 32])> {
    let t = get(db, id)?;
    Ok((
        t.entry,
        receipts::digest(&(t.args, t.turn.turn_id, t.call))?,
    ))
}

pub(super) fn verify_pending_live_ticket(
    db: &Connection,
    id: &ToolApprovalId,
) -> Result<(SessionId, bool)> {
    let t = get(db, id)?;
    let NeedsYouDetail::ToolApproval {
        session_id,
        requires_host_approval_receipt,
        ..
    } = t.entry.detail
    else {
        return Err(Error::Invalid);
    };
    Ok((
        session_id,
        requires_host_approval_receipt || t.entry.requires_host_approval_receipt,
    ))
}

pub(super) fn live_tool_digests(
    db: &Connection,
    session_id: &SessionId,
    bot_id: &BotId,
    tool_name: &str,
    target: &str,
    tier: AutonomyTier,
    mcp_min_autonomy: Option<AutonomyTier>,
) -> Result<([u8; 32], [u8; 32])> {
    Proposal::live_digests(
        db,
        session_id,
        bot_id,
        tool_name,
        target,
        tier,
        mcp_min_autonomy,
    )
}

pub(super) fn resolve(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let C::ResolveToolApproval {
        host_approval_receipt_id,
        ..
    } = &c
    else {
        return Err(Error::Invalid);
    };
    // Keep the in-memory removal ordered with the IMMEDIATE write. A racing
    // duplicate must observe the settled row before checking its spent grant.
    let _decision = k.turns.decisions.lock().map_err(|_| Error::Stopped)?;
    let grant = host_approval_receipt_id
        .as_ref()
        .map(|id| k.take_grant(s, id));
    let ack = k.store.db.write(move |db| {
        let C::ResolveToolApproval {
            session_id,
            approval_id,
            resolution,
            note,
            ..
        } = &c
        else {
            return Err(Error::Invalid);
        };
        let ticket = get(db, approval_id)?;
        let NeedsYouDetail::ToolApproval {
            session_id: expected,
            requires_host_approval_receipt,
            ..
        } = &ticket.entry.detail
        else {
            return Err(Error::Invalid);
        };
        if session_id != expected {
            return Err(Error::Denied);
        }
        if let Some(note) = note.as_ref().filter(|n| !n.trim().is_empty()) {
            valid(note.len() <= 1024)?;
            clean(note)?;
        }
        let reusable = *resolution == ToolApprovalResolution::ApprovedSession;
        let required = reusable
            || (*resolution == ToolApprovalResolution::ApprovedOnce
                && (*requires_host_approval_receipt
                    || ticket.entry.requires_host_approval_receipt));
        if required != grant.is_some() {
            return Err(Error::Denied);
        }
        if let Some(grant) = grant {
            grant?.consume(db, &c)?;
        }
        let updated = db.execute(
            "UPDATE tool_approvals SET resolution=?,reusable=? WHERE id=? AND resolution IS NULL",
            params![json(resolution)?, reusable, approval_id.as_str()],
        )?;
        require(updated == 1)?;
        ticket.publish(db, Authorization::Human(*resolution), None)?;
        w3_bots::refresh_pending(db, session_id)?;
        Ok(A::ToolApprovalResolved {
            session_id: session_id.clone(),
            approval_id: approval_id.clone(),
            resolution: *resolution,
            resolved_at_ms: now()?,
        })
    })?;
    k.changes.notify();
    Ok(ack)
}

pub(in crate::transport::wire) fn entries(
    db: &Connection,
    resolved: bool,
) -> Result<Vec<NeedsYouEntry>> {
    let mut q = db.prepare("SELECT body FROM tool_approvals WHERE resolution IS NULL OR ?")?;
    q.query_map([resolved], |r| r.get::<_, String>(0))?
        .map(|body| Ok(decode::<Ticket>(body?)?.entry))
        .collect()
}

use hex_core::{
    AutonomyLevel as Level, SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict,
    ToolRiskClass as Risk,
};
pub(in crate::transport::wire) fn level(tier: AutonomyTier) -> Level {
    match tier {
        AutonomyTier::L0 => Level::L0,
        AutonomyTier::L1 => Level::L1,
        AutonomyTier::L2 => Level::L2,
        AutonomyTier::L3 => Level::L3,
    }
}

const MAX_PERMISSION_ANCESTOR_DEPTH: usize = 64;

pub(in crate::transport::wire) fn to_core_mode(mode: SessionPermissionMode) -> Mode {
    match mode {
        SessionPermissionMode::ReadOnlyPlan => Mode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval => Mode::ControlledApproval,
        SessionPermissionMode::WorkspaceAuto => Mode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy => Mode::FullAutonomy,
    }
}

pub(in crate::transport::wire) fn from_core_mode(mode: Mode) -> SessionPermissionMode {
    match mode {
        Mode::ReadOnlyPlan => SessionPermissionMode::ReadOnlyPlan,
        Mode::ControlledApproval => SessionPermissionMode::ControlledApproval,
        Mode::WorkspaceAuto => SessionPermissionMode::WorkspaceAuto,
        Mode::FullAutonomy => SessionPermissionMode::FullAutonomy,
    }
}

/// Walks the `parent_session_id` ancestor chain recursively with cycle detection,
/// bounded depth, and fail-closed `ReadOnlyPlan` (`L0`) on cycle, depth overflow,
/// or missing/deleted ancestor (`INV-ADE-01`).
pub(in crate::transport::wire) fn parent_effective_permission(
    db: &Connection,
    session_id: &SessionId,
) -> Result<Option<Level>> {
    let global = level(settings::load(db)?.default_autonomy_tier);
    let session = SessionSummary::get(db, session_id)?;
    let Some(first_parent) = session.parent_session_id else {
        return Ok(None);
    };
    let mut visited = BTreeSet::new();
    visited.insert(session_id.clone());
    let mut ceiling = Mode::from_autonomy_level(global);
    let mut cursor = Some(first_parent);
    let mut depth = 0usize;
    while let Some(pid) = cursor {
        if depth >= MAX_PERMISSION_ANCESTOR_DEPTH || !visited.insert(pid.clone()) {
            return Ok(Some(Level::L0));
        }
        depth += 1;
        let Some(ancestor) = SessionSummary::find(db, &pid)? else {
            return Ok(Some(Level::L0));
        };
        ceiling = ceiling.min(to_core_mode(ancestor.permission_mode));
        if ceiling == Mode::ReadOnlyPlan {
            return Ok(Some(Level::L0));
        }
        cursor = ancestor.parent_session_id;
    }
    Ok(Some(ceiling.to_autonomy_level()))
}

/// Authoritative recursive effective permission resolver shared by DirectLlm, MCP,
/// terminal, chunked IDE writes, and approval validation (`INV-ADE-01`).
pub(in crate::transport::wire) fn effective_session_permission(
    db: &Connection,
    session_id: &SessionId,
) -> Result<Mode> {
    let global = level(settings::load(db)?.default_autonomy_tier);
    let session = SessionSummary::get(db, session_id)?;
    let parent_ceiling = parent_effective_permission(db, session_id)?;
    Ok(core::SessionPermissionPolicy::new(global, parent_ceiling)
        .effective_mode(to_core_mode(session.permission_mode)))
}

#[cfg(test)]
fn effective_mode(global: AutonomyTier, mode: SessionPermissionMode) -> Mode {
    core::SessionPermissionPolicy::new(level(global), None).effective_mode(to_core_mode(mode))
}

pub(in crate::transport::wire) fn capability(
    bot: &ToolPermissionProfile,
    profile: Option<&str>,
) -> (Mode, bool) {
    let (write, shell) = match bot {
        ToolPermissionProfile::StandardWorkspace => (true, true),
        ToolPermissionProfile::Custom {
            allow_write,
            allow_shell,
            ..
        } => (*allow_write, *allow_shell),
        ToolPermissionProfile::ReadOnly => (false, false),
    };
    let mode = match profile {
        _ if !write => Mode::ReadOnlyPlan,
        None | Some("full_autonomy") if shell => Mode::FullAutonomy,
        None | Some("full_autonomy" | "workspace_auto" | "standard_workspace") => {
            Mode::WorkspaceAuto
        }
        Some("controlled_approval") => Mode::ControlledApproval,
        _ => Mode::ReadOnlyPlan,
    };
    (mode, shell && mode != Mode::ReadOnlyPlan)
}

pub(in crate::transport::wire) fn turn_mode(
    db: &Connection,
    sid: &SessionId,
    bot: &Bot,
    route: Option<(&BackendId, &str)>,
) -> Result<Mode> {
    let mut mode =
        effective_session_permission(db, sid)?.min(capability(&bot.tool_permissions, None).0);
    if let Some((backend, model)) = route {
        for slot in FallbackChain::get(db, &bot.fallback_chain_id)?.slots {
            if &slot.backend_id == backend && slot.model_id == model {
                mode = mode
                    .min(capability(&bot.tool_permissions, slot.permission_profile.as_deref()).0);
            }
        }
    }
    Ok(mode)
}

pub(in crate::transport::wire) fn tier(mode: Mode) -> AutonomyTier {
    match mode {
        Mode::ReadOnlyPlan => AutonomyTier::L0,
        Mode::ControlledApproval => AutonomyTier::L1,
        Mode::WorkspaceAuto => AutonomyTier::L2,
        Mode::FullAutonomy => AutonomyTier::L3,
    }
}

pub(super) fn decision_for_session(
    db: &Connection,
    s: &SessionSummary,
    risk: Risk,
) -> Result<(AutonomyTier, Verdict)> {
    let mode = effective_session_permission(db, &s.session_id)?;
    Ok((tier(mode), mode.evaluate_tool_risk(risk, false)))
}

#[cfg(test)]
fn decision(
    global: AutonomyTier,
    mode: SessionPermissionMode,
    risk: Risk,
) -> (AutonomyTier, Verdict) {
    let mode = effective_mode(global, mode);
    (tier(mode), mode.evaluate_tool_risk(risk, false))
}

mod operation;
use operation::Proposal;
pub(in crate::transport::wire) use operation::has_plan_request;
pub(super) const PLAN_CONFLICT: &str = "This turn already has a plan";

pub(super) fn request(
    db: &Connection,
    lane: &Lane,
    call: String,
    args: serde_json::Value,
) -> Result<SafeU64> {
    let a = &lane.active;
    let proposal: Proposal = serde_json::from_value(args).map_err(|_| Error::Invalid)?;
    valid(proposal.target.len() <= 512 && call.len() <= 128)?;
    clean(&proposal.target)?;
    clean(&call)?;
    let session = SessionSummary::get(db, &a.session_id)?;
    let bot = Bot::get(db, &a.summary.bot_id)?;
    let (risk, subject) = proposal.check(&session, &bot)?;
    let (tier, verdict) = decision_for_session(db, &session, risk)?;
    require(verdict != Verdict::DenyReadOnlyPlan)?;
    if proposal.operation == "propose_plan" {
        if w3_work::plan_for_turn(db, &a.turn_id)?.is_some() {
            return lane.reject_plan(db, call, proposal.target);
        }
        valid(!w3_work::plan_title(proposal.target.lines().next().unwrap_or_default()).is_empty())?;
    }
    let human = verdict == Verdict::RequireHumanApproval
        || (verdict == Verdict::RequireScopedApproval && risk == Risk::CommandExec);
    let scope = session.workspace.scope_id().cloned();
    let generation = scope
        .as_ref()
        .map(|id| workspace::generation(db, id))
        .transpose()?;
    let args = receipts::digest(&proposal)?;
    let mut q = db.prepare("SELECT body FROM tool_approvals WHERE session=? AND reusable=1")?;
    for body in q.query_map([a.session_id.as_str()], |r| r.get::<_, String>(0))? {
        let mut prior: Ticket = decode(body?)?;
        if prior.subject == subject
            && prior.args == args
            && prior.generation == generation
            && prior.entry.workspace_scope_id == scope
            && prior.turn.bot_id == a.summary.bot_id
            && matches!(prior.entry.detail,NeedsYouDetail::ToolApproval{tier:t,..} if t==tier)
        {
            prior.turn = a.summary.clone();
            prior.call = call;
            return prior.publish(
                db,
                Authorization::Human(ToolApprovalResolution::ApprovedSession),
                Some(lane),
            );
        }
    }
    let id: ToolApprovalId = fresh().into();
    let entry = NeedsYouEntry {
        item_id: fresh().into(),
        title: "Tool permission".into(),
        summary: format!("{} — {}", proposal.operation, proposal.target),
        severity: if human {
            NeedsYouSeverity::High
        } else {
            NeedsYouSeverity::Medium
        },
        workspace_scope_id: scope.clone(),
        bot_id: Some(a.summary.bot_id.clone()),
        detail: NeedsYouDetail::ToolApproval {
            session_id: a.session_id.clone(),
            turn_id: Some(a.turn_id.clone()),
            approval_id: id.clone(),
            tool_name: proposal.operation,
            target: proposal.target,
            tier,
            requires_host_approval_receipt: human,
        },
        requires_host_approval_receipt: human,
        rev: 1.into(),
        created_at_ms: now()?,
    };
    let ticket = Ticket {
        entry,
        generation,
        turn: a.summary.clone(),
        args,
        call,
        subject,
        mcp_min_autonomy: None,
    };
    if verdict == Verdict::AutoAllow {
        return ticket.publish(db, Authorization::Automatic, Some(lane));
    }
    db.execute(
        "INSERT INTO tool_approvals(id,session,scope,body) VALUES(?,?,?,?)",
        params![
            id.as_str(),
            a.session_id.as_str(),
            scope.as_ref().map(|s| s.as_str()),
            json(&ticket)?
        ],
    )?;
    w3_bots::check_inbox(db)?;
    w3_bots::refresh_pending(db, &a.session_id)?;
    ticket.publish(db, Authorization::Pending, Some(lane))
}

enum Authorization {
    Automatic,
    Pending,
    Superseded,
    Human(ToolApprovalResolution),
}

impl Ticket {
    fn publish(
        &self,
        db: &Connection,
        authorization: Authorization,
        lane: Option<&Lane>,
    ) -> Result<SafeU64> {
        let NeedsYouDetail::ToolApproval {
            session_id,
            approval_id,
            tool_name,
            target,
            tier,
            requires_host_approval_receipt,
            ..
        } = self.entry.detail.clone()
        else {
            return Err(Error::Invalid);
        };
        let a = Active {
            session_id,
            turn_id: self.turn.turn_id.clone(),
            summary: self.turn.clone(),
            online: true,
            sent_effort: None,
        };
        let (status, resolution) = match authorization {
            Authorization::Automatic => (ToolExecutionStatus::Committed, None),
            Authorization::Pending => (ToolExecutionStatus::Running, None),
            Authorization::Superseded => (ToolExecutionStatus::Failed, None),
            Authorization::Human(r) if r == ToolApprovalResolution::Rejected => {
                (ToolExecutionStatus::Failed, Some(r))
            }
            Authorization::Human(r) => (ToolExecutionStatus::Committed, Some(r)),
        };
        let approved = status == ToolExecutionStatus::Committed;
        let text = if approved {
            let session = SessionSummary::get(db, &a.session_id)?;
            self.validate(db, &session)?
                .execute(db, &session, &self.turn)?
        } else {
            String::new()
        };
        let creates_plan = approved && tool_name == "propose_plan";
        let summary = if matches!(authorization, Authorization::Superseded) {
            PLAN_CONFLICT.into()
        } else if approved {
            match tool_name.as_str() {
                "propose_plan" => "Plan submitted for review",
                "run_look_around" => "Local look-around completed",
                _ => return Err(Error::Invalid),
            }
            .into()
        } else {
            self.entry.summary.clone()
        };
        let receipt = ToolReceiptSummary {
            call_id: self.call.clone(),
            tool_name: tool_name.clone(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status,
            summary,
            digest: None,
            affected_target: Some(target.clone()),
            payload: (!matches!(authorization, Authorization::Automatic)).then_some(
                ToolReceiptPayload::Approval {
                    approval_id,
                    tool_name,
                    target,
                    tier,
                    requires_host_approval_receipt,
                    resolution,
                    guardian_verdict: None,
                    guardian_source: None,
                    guardian_risk_note: None,
                },
            ),
        };
        let seq = a.publish_approval(db, receipt, text, lane)?;
        if creates_plan {
            operation::close_alternatives(db, &a)?;
        }
        Ok(seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effective_policy_is_never_above_either_ceiling() {
        use SessionPermissionMode::*;
        let modes = [
            ReadOnlyPlan,
            ControlledApproval,
            WorkspaceAuto,
            FullAutonomy,
        ];
        let tiers = [
            AutonomyTier::L0,
            AutonomyTier::L1,
            AutonomyTier::L2,
            AutonomyTier::L3,
        ];
        let risks = [
            Risk::ReadOnlyProbe,
            Risk::WorkspaceWrite,
            Risk::CommandExec,
            Risk::ExternalSideEffect,
            Risk::DestructiveMutation,
        ];
        let mut seed = 0x0277_cd41_u64;
        for _ in 0..2048 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let global = (seed >> 62) as usize;
            let requested = ((seed >> 56) & 3) as usize;
            let risk = risks[(seed % 5) as usize];
            let (tier, verdict) = decision(tiers[global], modes[requested], risk);
            let effective = global.min(requested);
            assert_eq!(tier, tiers[effective]);
            let expected = [
                Mode::ReadOnlyPlan,
                Mode::ControlledApproval,
                Mode::WorkspaceAuto,
                Mode::FullAutonomy,
            ][effective]
                .evaluate_tool_risk(risk, false);
            assert_eq!(verdict, expected, "seed={seed}");
        }
    }
}
