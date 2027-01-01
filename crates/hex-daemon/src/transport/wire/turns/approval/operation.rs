//! These are the only effects a model can propose. Neither accepts file paths or shell input.
use super::*;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub operation: String,
    pub target: String,
}

fn mcp_tool_risk(min_autonomy: AutonomyTier) -> Risk {
    match min_autonomy {
        AutonomyTier::L0 => Risk::ReadOnlyProbe,
        AutonomyTier::L1 => Risk::WorkspaceWrite,
        AutonomyTier::L2 => Risk::ExternalSideEffect,
        AutonomyTier::L3 => Risk::DestructiveMutation,
    }
}

// The broker card contains no argument plaintext. Guardian hashes these same bytes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpTarget<'a> {
    server_id: &'a str,
    tool_name: &'a str,
    schema_sha256: String,
    arguments_sha256: String,
    minimum_autonomy: AutonomyTier,
    hook_review: bool,
}

impl live::tools::LiveApprovalBroker {
    pub(in crate::transport::wire::turns) fn mcp_target(
        auth: &crate::mcp::exposure::InvokeAuthorization,
        arguments: &serde_json::Value,
        hook_review: bool,
    ) -> Result<String> {
        let target = json(&McpTarget {
            server_id: &auth.spec.server_id,
            tool_name: &auth.spec.tool_name,
            schema_sha256: auth.spec.schema_sha256.to_hex(),
            arguments_sha256: core::sha256(json(arguments)?.as_bytes()).to_hex(),
            minimum_autonomy: auth.minimum_autonomy,
            hook_review,
        })?;
        // register_with_bucket truncates display targets at 512 bytes.
        valid(target.len() <= 512)?;
        Ok(target)
    }

    pub(in crate::transport::wire::turns) fn check_mcp_dispatch(
        db: &Connection,
        active: &Active,
        id: &ToolApprovalId,
        call: &str,
        target: &str,
    ) -> Result<()> {
        let ticket: Ticket = decode(db.query_row(
            "SELECT body FROM tool_approvals WHERE id=? AND session=? AND reusable=0
             AND resolution IN (?,?)",
            params![
                id.as_str(),
                active.session_id.as_str(),
                json(&ToolApprovalResolution::ApprovedOnce)?,
                json(&ToolApprovalResolution::ApprovedSession)?
            ],
            |r| r.get(0),
        )?)?;
        let s = SessionSummary::get(db, &active.session_id)?;
        require(
            ticket.turn == active.summary
                && ticket.call == call
                && ticket.entry.workspace_scope_id == s.workspace.scope_id().cloned()
                && matches!(&ticket.entry.detail, NeedsYouDetail::ToolApproval {
                approval_id, turn_id: Some(turn), ..
            } if approval_id == id && turn == &active.turn_id),
        )?;
        let p = ticket.validate(db, &s)?;
        require(p.operation == "mcp_invoke" && p.target == target)?;
        // A deterministic Guardian write is best effort. Require its actual matching row.
        require(db.query_row(
            "SELECT count(*)=1 FROM guardian_reviews WHERE session_id=? AND turn_id=?
             AND tool_call_id=? AND tool_name='mcp_invoke' AND command_sha256=?
             AND verdict='escalate_needs_you' AND parent_cancelled=0",
            params![
                active.session_id.as_str(),
                active.turn_id.as_str(),
                call,
                core::ContentDigest::from_bytes(ticket.args).to_hex()
            ],
            |r| r.get(0),
        )?)
    }
}

fn live_args(
    proposal: &Proposal,
    mcp_min_autonomy: Option<AutonomyTier>,
) -> Result<([u8; 32], bool)> {
    match mcp_min_autonomy {
        Some(min) => {
            let target: McpTarget<'_> =
                serde_json::from_str(&proposal.target).map_err(|_| Error::Invalid)?;
            require(proposal.operation == "mcp_invoke" && target.minimum_autonomy == min)?;
            for digest in [target.arguments_sha256, target.schema_sha256] {
                require(digest.parse::<core::ContentDigest>().is_ok())?;
            }
            let digest = core::sha256(proposal.target.as_bytes());
            Ok((*digest.as_bytes(), target.hook_review))
        }
        None => {
            // Hook-reviewed patches carry the complete JSON input, ordinary patches a path.
            let patch = proposal.operation == "apply_patch"
                && proposal.target.starts_with('{')
                && serde_json::from_str(&proposal.target)
                    .is_ok_and(|v| live::tools::patch_tool::parse_patch_args(&v).is_ok());
            Ok((receipts::digest(proposal)?, patch))
        }
    }
}

impl Proposal {
    fn subject_digest(s: &SessionSummary, bot: &Bot) -> Result<[u8; 32]> {
        let mut config = bot.look_around.clone();
        config.last_run_at_ms = None;
        receipts::digest(&(
            &s.session_id,
            &s.target,
            &s.workspace,
            &bot.bot_id,
            bot.soul.soul_rev,
            bot.tool_permissions,
            &bot.capability_overrides,
            config,
        ))
    }

    pub(super) fn check(&self, s: &SessionSummary, bot: &Bot) -> Result<(Risk, [u8; 32])> {
        use ToolPermissionProfile::*;
        let risk = match self.operation.as_str() {
            "propose_plan" => {
                require(matches!(
                    bot.tool_permissions,
                    StandardWorkspace
                        | Custom {
                            allow_write: true,
                            ..
                        }
                ))?;
                let lines = self.target.lines().map(str::trim).collect::<Vec<_>>();
                valid(
                    (2..=8).contains(&lines.len())
                        && lines
                            .iter()
                            .all(|l| !l.is_empty() && !l.contains(['<', '>'])),
                )?;
                Risk::WorkspaceWrite
            }
            "run_look_around" => {
                require(
                    matches!(
                        bot.tool_permissions,
                        StandardWorkspace
                            | Custom {
                                allow_shell: true,
                                ..
                            }
                    ) && self.target == "current_bot"
                        && bot.look_around.enabled
                        && (s.workspace.scope_id().is_some() || bot.default_workspace_id.is_none()),
                )?;
                Risk::CommandExec
            }
            _ => return Err(Error::Invalid),
        };
        Ok((risk, Self::subject_digest(s, bot)?))
    }

    /// Validates live DirectLlm coding & MCP tool tickets (`apply_patch`, `run_shell`,
    /// `mcp_invoke`) for `AttestHumanApproval` and `ResolveToolApproval`. Not reachable
    /// via legacy `request_approval`.
    pub(super) fn check_live_tool(
        &self,
        s: &SessionSummary,
        bot: &Bot,
        tier: AutonomyTier,
        mcp_min_autonomy: Option<AutonomyTier>,
    ) -> Result<(Risk, [u8; 32])> {
        use ToolPermissionProfile::*;
        valid(!self.target.is_empty() && self.target.len() <= 512)?;
        let risk = match self.operation.as_str() {
            "native_write" => {
                require(s.workspace.scope_id().is_some() && mcp_min_autonomy.is_none())?;
                require(matches!(
                    bot.tool_permissions,
                    StandardWorkspace
                        | Custom {
                            allow_write: true,
                            ..
                        }
                ))?;
                Risk::WorkspaceWrite
            }
            "native_command" => {
                require(s.workspace.scope_id().is_some() && mcp_min_autonomy.is_none())?;
                require(matches!(
                    bot.tool_permissions,
                    StandardWorkspace
                        | Custom {
                            allow_shell: true,
                            ..
                        }
                ))?;
                match live::tools::shell_lex::unwrap_single_login_shell(&self.target).as_str() {
                    None => Risk::DestructiveMutation,
                    Some(inner)
                        if live::tools::shell_risk::classify_shell_risk(inner)
                            == Risk::DestructiveMutation
                            || live::tools::shell_risk::is_push_or_setup_hook(inner)
                            || tier == AutonomyTier::L3 =>
                    {
                        Risk::DestructiveMutation
                    }
                    Some(_) => Risk::CommandExec,
                }
            }
            "apply_patch" => {
                require(s.workspace.scope_id().is_some() && mcp_min_autonomy.is_none())?;
                require(matches!(
                    bot.tool_permissions,
                    StandardWorkspace
                        | Custom {
                            allow_write: true,
                            ..
                        }
                ))?;
                Risk::WorkspaceWrite
            }
            "run_shell" | "proc_start" => {
                require(s.workspace.scope_id().is_some() && mcp_min_autonomy.is_none())?;
                require(matches!(
                    bot.tool_permissions,
                    StandardWorkspace
                        | Custom {
                            allow_shell: true,
                            ..
                        }
                ))?;
                let parsed;
                let command = if self.operation == "proc_start" {
                    let args = serde_json::from_str(&self.target).map_err(|_| Error::Invalid)?;
                    parsed = live::tools::proc_tools::parse_proc_start_args(&args)
                        .map_err(|_| Error::Invalid)?;
                    require(live::tools::proc_approval_target(&parsed, &[])? == self.target)?;
                    &parsed.command
                } else {
                    &self.target
                };
                if live::tools::bash_tool::classify_shell_risk(command) == Risk::DestructiveMutation
                    || tier == AutonomyTier::L3
                {
                    Risk::DestructiveMutation
                } else {
                    Risk::CommandExec
                }
            }
            "mcp_invoke" => {
                let min_autonomy = mcp_min_autonomy.ok_or(Error::Invalid)?;
                require(s.workspace.scope_id().is_some() && tier != AutonomyTier::L0)?;
                require(bot.tool_permissions != ReadOnly || min_autonomy == AutonomyTier::L0)?;
                mcp_tool_risk(min_autonomy)
            }
            _ => return Err(Error::Invalid),
        };
        Ok((risk, Self::subject_digest(s, bot)?))
    }

    pub(in crate::transport::wire::turns) fn live_digests(
        db: &Connection,
        session_id: &SessionId,
        bot_id: &BotId,
        tool_name: &str,
        target: &str,
        tier: AutonomyTier,
        mcp_min_autonomy: Option<AutonomyTier>,
    ) -> Result<([u8; 32], [u8; 32])> {
        let session = SessionSummary::get(db, session_id)?;
        let bot = Bot::get(db, bot_id)?;
        let proposal = Self {
            operation: tool_name.to_owned(),
            target: target.to_owned(),
        };
        let (_, subject) = proposal.check_live_tool(&session, &bot, tier, mcp_min_autonomy)?;
        Ok((live_args(&proposal, mcp_min_autonomy)?.0, subject))
    }

    pub(super) fn execute(
        &self,
        db: &Connection,
        s: &SessionSummary,
        t: &TurnSummary,
    ) -> Result<String> {
        match self.operation.as_str() {
            "propose_plan" => {
                // An older Pending card is never evidence that this call succeeded.
                require(w3_work::plan_for_turn(db, &t.turn_id)?.is_none())?;
                Ok(format!(
                    "<proposed_plan>\n{}\n</proposed_plan>",
                    self.target
                ))
            }
            "run_look_around" => {
                w3_bots::run_patrol(db, t.bot_id.clone(), s.workspace.scope_id().cloned())?;
                w3_bots::check_inbox(db)?;
                Ok(String::new())
            }
            _ => Err(Error::Invalid),
        }
    }
}

impl Ticket {
    pub(super) fn validate(&self, db: &Connection, s: &SessionSummary) -> Result<Proposal> {
        let NeedsYouDetail::ToolApproval {
            tool_name,
            target,
            tier,
            session_id,
            requires_host_approval_receipt,
            ..
        } = &self.entry.detail
        else {
            return Err(Error::Invalid);
        };
        let id = &self.turn.bot_id;
        context::writable(db, session_id)?;
        workspace::check(db, s)?;
        if let Some(scope) = s.workspace.scope_id() {
            admission::check_bind(db, scope)?;
        }
        require(
            !s.archived
                && session_id == &s.session_id
                && self.entry.bot_id.as_ref() == Some(id)
                && handoff::route(db, &s.target, std::slice::from_ref(id))?.contains(id)
                && s.workspace
                    .scope_id()
                    .map(|scope| workspace::generation(db, scope))
                    .transpose()?
                    == self.generation,
        )?;
        let proposal = Proposal {
            operation: tool_name.clone(),
            target: target.clone(),
        };
        let bot = Bot::get(db, id)?;
        let (risk, subject) = match tool_name.as_str() {
            "native_write" | "native_command" | "apply_patch" | "run_shell" | "proc_start"
            | "mcp_invoke" => proposal.check_live_tool(s, &bot, *tier, self.mcp_min_autonomy)?,
            _ => {
                require(self.mcp_min_autonomy.is_none())?;
                proposal.check(s, &bot)?
            }
        };
        let (current, verdict) = if matches!(
            tool_name.as_str(),
            "native_write" | "native_command" | "apply_patch" | "run_shell" | "proc_start"
        ) {
            let mode = turn_mode(
                db,
                session_id,
                &bot,
                Some((&self.turn.backend_id, &self.turn.model_id)),
            )?;
            (super::tier(mode), mode.evaluate_tool_risk(risk, false))
        } else {
            decision_for_session(db, s, risk)?
        };
        // Only the host's live broker can create these tickets. Ordinary proposals
        // cannot select native_write or native_command, including via an agent-supplied call id.
        let (expected_args, hook_review) = live_args(&proposal, self.mcp_min_autonomy)?;
        let expected_human = hook_review
            || matches!(tool_name.as_str(), "native_write" | "native_command")
            || verdict == Verdict::RequireHumanApproval
            || (verdict == Verdict::RequireScopedApproval && risk == Risk::CommandExec);
        require(
            verdict != Verdict::DenyReadOnlyPlan
                && *tier == current
                && *requires_host_approval_receipt == expected_human
                && self.entry.requires_host_approval_receipt == expected_human
                && subject == self.subject
                && expected_args == self.args,
        )?;
        Ok(proposal)
    }
}

pub(in crate::transport::wire) fn has_plan_request(
    db: &Connection,
    session: &SessionId,
    turn: &TurnId,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_approvals WHERE session=?
         AND json_extract(body,'$.turn.turn_id')=?
         AND json_extract(body,'$.entry.detail.tool_name')='propose_plan')",
        [session.as_str(), turn.as_str()],
        |r| r.get(0),
    )?)
}

pub(super) fn close_alternatives(db: &Connection, a: &Active) -> Result<()> {
    require(w3_work::plan_for_turn(db, &a.turn_id)?.is_some_and(|plan| {
        plan.session_id == a.session_id
            && plan.turn_id.as_ref() == Some(&a.turn_id)
            && plan.status == ProposedPlanStatus::Pending
    }))?;
    // System closure is not a human rejection. Retain the original ticket and call identity.
    let mut close = db.prepare(
        "UPDATE tool_approvals SET resolution=?, reusable=0
         WHERE resolution IS NULL AND session=? AND json_extract(body,'$.turn.turn_id')=?
         AND json_extract(body,'$.entry.detail.tool_name')='propose_plan'
         RETURNING body",
    )?;
    let tickets = close
        .query_map(
            params![
                json(&"superseded")?,
                a.session_id.as_str(),
                a.turn_id.as_str()
            ],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !tickets.is_empty() {
        for body in tickets {
            decode::<Ticket>(body)?.publish(db, Authorization::Superseded, None)?;
        }
        w3_bots::refresh_pending(db, &a.session_id)?;
    }
    Ok(())
}
