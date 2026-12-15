//! These are the only effects a model can propose. Neither accepts file paths or shell input.
use super::*;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub operation: String,
    pub target: String,
}

impl Proposal {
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
        let mut config = bot.look_around.clone();
        config.last_run_at_ms = None;
        let subject = receipts::digest(&(
            &s.session_id,
            &s.target,
            &s.workspace,
            &bot.bot_id,
            bot.soul.soul_rev,
            bot.tool_permissions,
            &bot.capability_overrides,
            config,
        ))?;
        Ok((risk, subject))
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
        let (risk, subject) = proposal.check(s, &Bot::get(db, id)?)?;
        let (current, verdict) = decision(
            settings::load(db)?.default_autonomy_tier,
            s.permission_mode,
            risk,
        );
        require(
            verdict != Verdict::DenyReadOnlyPlan
                && *tier == current
                && subject == self.subject
                && receipts::digest(&proposal)? == self.args,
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
