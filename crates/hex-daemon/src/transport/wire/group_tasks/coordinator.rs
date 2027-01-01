//! Shared server-side authority for DirectLlm and the authenticated ADE launcher.
use super::*;
use crate::mcp::ade_server::GroupCoordBinding as Binding;
use serde_json::{Value, json};
use turns::live::tools::schema;

pub(in crate::transport::wire) fn group(
    db: &Connection,
    s: &SessionSummary,
) -> Result<Option<(Group, BotId)>> {
    let SessionTarget::GroupChat { group_id } = &s.target else {
        return Ok(None);
    };
    let g = Group::get(db, group_id)?;
    let GroupRoutingMode::LeadBot { lead_bot_id } = g.policy.routing_mode.clone() else {
        return Ok(None);
    };
    require(!s.archived && g.member_bot_ids.contains(&lead_bot_id))?;
    Ok(Some((g, lead_bot_id)))
}

impl Binding {
    pub(crate) fn tool_error(name: &str, error: Error) -> (i32, String) {
        use GroupTaskCloseBlockReason::*;
        if matches!(
            error,
            Error::Invalid | Error::Rpc(ErrorCode::ValidationFailed)
        ) {
            return (-32003, "Invalid group arguments. Use only schema fields and omit unused optional keys. UTF-8 limits in bytes: title 200 (single line), done_means 1024, instruction 4096, comment 2048. linked_rel_paths accepts at most 16 unique primary workspace relative paths (256 bytes each), no absolute paths, alias://, dot segments or trailing slash. Put read-only references in instruction. owner_bot_id or target_bot_id must be a non-lead member UUID. delegate=true requires owner_bot_id and nonempty instruction.".into());
        }
        if matches!(error, Error::Stale) {
            return (
                -32003,
                "Task revision changed. Call group_list_tasks and retry with the latest rev."
                    .into(),
            );
        }
        if let Error::Protocol(err) = error
            && err.code == ErrorCode::Conflict
            && let Some(details) = err.details
            && let Ok(blocks) = serde_json::from_str::<Vec<GroupTaskCloseBlockReason>>(&details)
            && !blocks.is_empty()
        {
            let reasons = blocks
                .iter()
                .map(|block| match block {
                    ActiveChildTurns { .. } => "ActiveChildTurns",
                    UnresolvedNeedsYou { .. } => "UnresolvedNeedsYou",
                    UnresolvedAskWizards { .. } => "UnresolvedAskWizards",
                    UnresolvedFailedBranches { .. } => "UnresolvedFailedBranches",
                    BlockingOpenPrs { .. } => "BlockingOpenPrs",
                    LastLinkedTurnNotCompleted => "LastLinkedTurnNotCompleted",
                    DependencyQueryFailed { .. } => "DependencyQueryFailed",
                })
                .collect::<Vec<_>>()
                .join(", ");
            return (
                -32003,
                format!("Task closure blocked ({reasons}). Call group_list_tasks before retrying."),
            );
        }
        (-32003, Self::denial_hint(name).into())
    }

    pub(crate) fn denial_hint(name: &str) -> &'static str {
        if name == "group_update_task" {
            "Check task revision and ownership. Specialists may only comment. Only the coordinator may close after verifying results and resolving active turns, failures and pending reviews."
        } else {
            "Group operation denied. Check task revision, membership, ownership and limits."
        }
    }
    pub(crate) fn single(store: &Store, sid: &SessionId) -> Option<Self> {
        let sid = sid.clone();
        store
            .db
            .call(move |db| {
                let active = turns::active(db, &sid)?;
                let [turn] = active.as_slice() else {
                    return Ok(None);
                };
                Self::load(db, &sid, &turn.bot_id)
            })
            .ok()
            .flatten()
    }
    pub(crate) fn capture(store: &Store, sid: &SessionId, bot: &BotId) -> Result<Option<Self>> {
        let (sid, bot) = (sid.clone(), bot.clone());
        store.db.call(move |db| Self::load(db, &sid, &bot))
    }
    fn load(db: &Connection, sid: &SessionId, bot: &BotId) -> Result<Option<Self>> {
        let s = SessionSummary::get(db, sid)?;
        let Some((group, lead)) = group(db, &s)? else {
            return Ok(None);
        };
        workspace::check(db, &s)?;
        require(s.is_running && group.member_bot_ids.contains(bot))?;
        let actor = Bot::get(db, bot)?;
        w3_bots::check_turn(db, &s, &actor)?;
        let mut active = turns::active(db, sid)?
            .into_iter()
            .filter(|t| &t.bot_id == bot);
        let turn = active.next().ok_or(Error::Denied)?;
        require(
            active.next().is_none()
                && matches!(turn.state, TurnState::Streaming | TurnState::Queued),
        )?;
        let scope = s.workspace.scope_id().cloned();
        let root = scope
            .as_ref()
            .map(|sc| {
                let r = workspace::persisted_roots(db, sc)?
                    .into_iter()
                    .next()
                    .ok_or(Error::Denied)?;
                require(workspace::fingerprint(&r.canonical_path)? == r.directory)?;
                Ok::<_, Error>((r.generation, r.directory, r.canonical_path))
            })
            .transpose()?;
        Ok(Some(Self {
            session: sid.clone(),
            bot: bot.clone(),
            bot_rev: actor.soul.soul_rev,
            group_rev: group.updated_at_ms,
            turn: turn.turn_id,
            attempt: turn.attempt_epoch,
            group: group.group_id,
            lead,
            scope,
            root,
        }))
    }
    pub(crate) fn is_group_tool(name: &str) -> bool {
        schema::GROUP_TOOLS.contains(&name)
    }
    pub(crate) fn definitions() -> Vec<Value> {
        schema::group_tools().into_iter().map(|t|json!({"name":t.name,"description":t.schema["description"],"inputSchema":t.schema})).collect()
    }
    pub(crate) fn call(
        &self,
        store: &Store,
        name: &str,
        mut args: Value,
        revoked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<String> {
        let spec = schema::group_tools()
            .into_iter()
            .find(|t| t.name == name)
            .ok_or(Error::Denied)?;
        hex_core::SecretRedactor::new()
            .inspect_workspace_source(&args.to_string())
            .map_err(|_| Error::Denied)?;
        hex_agent::normalize_group_arguments(&spec.schema, &mut args);
        valid(schema::matches_schema(&spec.schema, &args))?;
        let pinned = self.clone();
        store.db.write(move |db| {
            require(
                !revoked.load(std::sync::atomic::Ordering::Acquire)
                    && Self::load(db, &pinned.session, &pinned.bot)?.as_ref() == Some(&pinned),
            )?;
            let v = pinned.execute(db, &spec.name, args)?;
            require(!revoked.load(std::sync::atomic::Ordering::Acquire))?;
            json(&v)
        })
    }
    fn execute(&self, db: &Connection, name: &str, args: Value) -> Result<Value> {
        let s = SessionSummary::get(db, &self.session)?;
        let g = Group::get(db, &self.group)?;
        let is_lead = self.bot == self.lead;
        let actor = Bot::get(db, &self.bot)?;
        match name {
            "group_list_members" => {
                return Ok(json!(coordinator_prompt::members(db, &s, &g, &self.lead)?));
            }
            "group_list_tasks" => {
                return Ok(json!(coordinator_prompt::board(
                    db,
                    &self.session,
                    &self.group,
                    false
                )?));
            }
            "group_update_task" => {}
            _ => require(is_lead)?,
        }
        let shield = match (&self.scope, &self.root) {
            (Some(sc), Some((generation, directory, path))) => w3_work::files::Root::from_verified(
                self.session.clone(),
                sc.clone(),
                generation.clone(),
                directory.clone(),
                path.clone(),
            )?
            .shield()?,
            _ => {
                valid(args.get("linked_rel_paths").is_none())?;
                hex_core::PrivacyShield::absent()
            }
        };
        let args: Ask = serde_json::from_value(args).map_err(|_| Error::Invalid)?;
        let create = name == "group_create_task";
        let delegate = name == "group_delegate_bot"
            || (create && args.delegate.unwrap_or(args.owner_bot_id.is_some()));
        let owner = args.target_bot_id.or(args.owner_bot_id);
        if let Some(id) = &owner {
            require(is_lead)?;
            valid(id != &self.lead && g.member_bot_ids.contains(id))?;
            w3_bots::check_turn(db, &s, &Bot::get(db, id)?)?;
        }
        let mut wave = CoordinatorWaveState::find(db, &self.session)?;
        let instruction = args.instruction.unwrap_or_default();
        if delegate {
            let target = owner.as_ref().ok_or(Error::Invalid)?;
            valid(!instruction.trim().is_empty() && instruction.len() <= 4096)?;
            let bot = Bot::get(db, target)?;
            let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
            require(
                chain
                    .slots
                    .iter()
                    .any(|slot| matches!(slot.health, FallbackSlotHealth::Ready)),
            )?;
            require(
                !turns::active(db, &self.session)?
                    .iter()
                    .any(|t| &t.bot_id == target),
            )?;
            let w = wave.get_or_insert_with(|| CoordinatorWaveState::new(self));
            require(
                w.lead_turn == self.turn
                    && w.lead == self.lead
                    && w.job.is_none()
                    && w.group == self.group
                    && w.generation == self.root.as_ref().map(|r| r.0.clone()),
            )?;
            if let Some(id) = &args.task_id {
                let task = load_task(db, id)?;
                require(
                    !create
                        && task.group_id == self.group
                        && task.session_id.as_ref() == Some(&self.session)
                        && !task.status.is_closed(),
                )?;
                if w.queued(id, target) {
                    require(task.owner_bot_id.as_ref() == Some(target))?;
                    return Ok(json!({"task_id":id,"delegated":true,"already_queued":true,
                        "dispatch_state":"queued_for_turn_end"}));
                }
            }
            if !w.global_budget(g.policy.max_bot_hops) {
                let turn = turns::active(db, &self.session)?
                    .into_iter()
                    .find(|t| t.turn_id == self.turn)
                    .ok_or(Error::Denied)?;
                w3_bots::queue_halt(
                    db,
                    &self.session,
                    &turn,
                    "Coordinator budget reached. Review the remaining assignments.",
                )?;
                w.halted = true;
                w.save(db)?;
                return Ok(json!({"status":"needs_you"}));
            }
            if !w.within_budget(g.policy.max_bot_hops) {
                return Ok(json!({"status":"batch_full","queued_count":w.batch.len(),
                    "dispatch_state":"queued_for_turn_end"}));
            }
            require(
                !w.batch
                    .iter()
                    .any(|p| &p.bot == target || Some(&p.task) == args.task_id.as_ref()),
            )?;
        }
        let cmd = if create {
            C::CreateGroupTask {
                group_id: self.group.clone(),
                session_id: Some(self.session.clone()),
                title: args.title.ok_or(Error::Invalid)?,
                done_means: args.done_means.unwrap_or_default(),
                status: GroupTaskStatus::Planned,
                priority: args.priority.unwrap_or(GroupTaskPriority::Medium),
                owner_bot_id: owner.clone(),
                linked_turn_id: None,
                linked_rel_paths: args.linked_rel_paths.unwrap_or_default(),
            }
        } else {
            let task = load_task(db, &args.task_id.ok_or(Error::Invalid)?)?;
            require(
                task.group_id == self.group && task.session_id.as_ref() == Some(&self.session),
            )?;
            require(is_lead || task.owner_bot_id.as_ref() == Some(&self.bot))?;
            if name == "group_update_task"
                && owner.is_none()
                && args.title.is_none()
                && args.priority.is_none()
                && args.status.is_none()
                && args.done_means.is_none()
                && args.linked_rel_paths.is_none()
            {
                if args.rev != Some(task.rev) {
                    return Err(Error::Stale);
                }
                mutations::comment(
                    db,
                    &task.task_id,
                    args.comment.ok_or(Error::Invalid)?,
                    &actor,
                )?;
                let current = load_task(db, &task.task_id)?;
                return Ok(
                    json!({"task_id":current.task_id,"rev":current.rev,"status":current.status}),
                );
            }
            if !is_lead {
                return Err(Error::Denied);
            }
            if owner.is_some() {
                require(
                    !task.status.is_closed()
                        && !wave.as_ref().is_some_and(|w| {
                            w.batch
                                .iter()
                                .any(|p| p.task == task.task_id && p.result.is_none())
                        }),
                )?;
            }
            C::UpdateGroupTask {
                task_id: task.task_id,
                expected_rev: args.rev.unwrap_or(task.rev),
                title: args.title,
                done_means: args.done_means,
                status: args.status,
                priority: args.priority,
                owner_bot_id: owner.as_ref().map(|v| OptionalStringPatch::Set {
                    value: v.to_string(),
                }),
                linked_turn_id: None,
                linked_rel_paths: args.linked_rel_paths,
                force_reason: None,
                host_approval_receipt_id: None,
            }
        };
        // The binding was reloaded inside this transaction. Only a returned wave owns a wake.
        let wake = wave
            .as_ref()
            .filter(|w| {
                is_lead
                    && w.session == self.session
                    && w.lead == self.bot
                    && w.lead_turn == self.turn
                    && w.group == self.group
                    && w.round > 0
                    && w.wave_id != self.turn
                    && w.job.is_none()
                    && w.generation == self.root.as_ref().map(|r| r.0.clone())
            })
            .map(|w| &w.lead_turn);
        let A::GroupTaskSaved { mut task } =
            mutations::apply(db, cmd, &shield, Some(&actor), wake)?
        else {
            return Err(Error::Invalid);
        };
        if let Some(body) = args.comment {
            mutations::comment(db, &task.task_id, body, &actor)?;
            task = load_task(db, &task.task_id)?;
        }
        if delegate {
            let mut w = wave.ok_or(Error::Denied)?;
            w.batch.push(PendingDelegation {
                task: task.task_id.clone(),
                bot_rev: Bot::get(db, owner.as_ref().ok_or(Error::Invalid)?)?
                    .soul
                    .soul_rev,
                bot: owner.ok_or(Error::Invalid)?,
                instruction,
                turn: None,
                result: None,
            });
            w.delegated += 1;
            w.save(db)?;
        }
        let mut reply = json!({"task_id":task.task_id,"rev":task.rev,"status":task.status,"delegated":delegate});
        if delegate {
            reply["dispatch_state"] = json!("queued_for_turn_end");
        }
        Ok(reply)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    title: Option<String>,
    done_means: Option<String>,
    priority: Option<GroupTaskPriority>,
    status: Option<GroupTaskStatus>,
    owner_bot_id: Option<BotId>,
    target_bot_id: Option<BotId>,
    task_id: Option<GroupTaskId>,
    rev: Option<SafeU64>,
    instruction: Option<String>,
    delegate: Option<bool>,
    linked_rel_paths: Option<Vec<String>>,
    comment: Option<String>,
}
