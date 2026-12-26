use super::*;
use LookAroundSuggestionStatus as Status;
use NeedsYouDecision as Decision;
use NeedsYouDetail as Detail;

#[derive(Serialize, Deserialize)]
pub(super) struct Question {
    pub(super) entry: NeedsYouEntry,
    pub(super) generation: Option<String>,
    answer: Option<Decision>,
    #[serde(default)]
    pub(super) soul_rev: Option<SafeU64>,
    // Only host circuit breakers set this. Ordinary questions have no queue privilege.
    #[serde(default)]
    pub(super) queued: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) halt_group: Option<bool>,
}
impl Record for Question {
    type Key = NeedsYouEntryId;
    const NAME: &'static str = "needs_you_entries";
    fn id(&self) -> &NeedsYouEntryId {
        &self.entry.item_id
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    question: String,
    options: Vec<AskedOption>,
    #[serde(default)]
    allow_multiple: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskedOption {
    option_id: String,
    label: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    recommended: bool,
}

fn check_question_text(s: &str, cap: usize) -> Result<()> {
    valid(
        !s.chars()
            .any(|c| matches!(c, '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
    )?;
    clean_catalog_text(s, cap, false)
}
pub(in crate::transport::wire) fn ask(
    db: &Connection,
    session_id: &SessionId,
    turn: &TurnSummary,
    args: serde_json::Value,
) -> Result<()> {
    question(db, session_id, turn, args)?.save(db)?;
    refresh_pending(db, session_id)?;
    check_inbox(db)
}

pub(super) fn question(
    db: &Connection,
    session_id: &SessionId,
    turn: &TurnSummary,
    args: serde_json::Value,
) -> Result<Question> {
    let Asked {
        question,
        options,
        allow_multiple,
    } = serde_json::from_value(args).map_err(|_| Error::Invalid)?;
    valid((2..=8).contains(&options.len()))?;
    check_question_text(&question, 512)?;
    let mut seen = std::collections::HashSet::new();
    for option in &options {
        valid(
            !option.option_id.is_empty()
                && option.option_id.len() <= 48
                && option
                    .option_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                && seen.insert(&option.option_id),
        )?;
        clean_identifier_token(&option.option_id, 48)?;
        check_question_text(&option.label, 128)?;
        if !option.description.is_empty() {
            check_question_text(&option.description, 256)?;
        }
    }
    let session = SessionSummary::get(db, session_id)?;
    workspace::check(db, &session)?;
    require(session.is_running && turns::active(db, session_id)?.contains(turn))?;
    let scope = session.workspace.scope_id().cloned();
    let generation = scope
        .as_ref()
        .map(|id| workspace::generation(db, id))
        .transpose()?;
    let entry = NeedsYouEntry {
        item_id: fresh().into(),
        title: "Bot question".into(),
        summary: question.clone(),
        severity: NeedsYouSeverity::Medium,
        workspace_scope_id: scope,
        bot_id: Some(turn.bot_id.clone()),
        detail: Detail::BotQuestion {
            session_id: session_id.clone(),
            turn_id: Some(turn.turn_id.clone()),
            bot_id: turn.bot_id.clone(),
            question,
            options: options
                .into_iter()
                .map(|o| NeedsYouOption {
                    option_id: o.option_id,
                    label: o.label,
                    description: o.description,
                    recommended: o.recommended,
                })
                .collect(),
            allow_multiple,
        },
        requires_host_approval_receipt: false,
        rev: SafeU64::from_u32(1),
        created_at_ms: now()?,
    };
    Ok(Question {
        entry,
        generation,
        answer: None,
        soul_rev: Some(Bot::get(db, &turn.bot_id)?.soul.soul_rev),
        queued: None,
        halt_group: None,
    })
}
impl Question {
    fn session(&self, db: &Connection) -> Result<SessionSummary> {
        let Detail::BotQuestion {
            session_id, bot_id, ..
        } = &self.entry.detail
        else {
            return Err(Error::Invalid);
        };
        let session = SessionSummary::get(db, session_id)?;
        workspace::check(db, &session)?;
        let scope = session.workspace.scope_id();
        let member = match &session.target {
            SessionTarget::DirectBot { bot_id: id } => id == bot_id,
            SessionTarget::GroupChat { group_id } => {
                Group::get(db, group_id)?.member_bot_ids.contains(bot_id)
            }
        };
        if !member
            || scope != self.entry.workspace_scope_id.as_ref()
            || scope.map(|s| workspace::generation(db, s)).transpose()? != self.generation
        {
            return Err(Error::Denied);
        }
        Ok(session)
    }
    pub(super) fn visible(&self, db: &Connection) -> Result<bool> {
        match self.session(db) {
            Ok(_) => Ok(true),
            Err(Error::Denied) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn selection(&self, decision: &Decision) -> Result<Option<String>> {
        let Detail::BotQuestion {
            options,
            allow_multiple,
            ..
        } = &self.entry.detail
        else {
            return Err(Error::Invalid);
        };
        if let Decision::SelectOptions { option_ids } = decision {
            valid(!option_ids.is_empty() && (*allow_multiple || option_ids.len() == 1))?;
            let labels = options
                .iter()
                .filter(|o| option_ids.contains(&o.option_id))
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>();
            valid(labels.len() == option_ids.len())?;
            return Ok(Some(format!(
                "{} — {}",
                self.entry.summary,
                labels.join(", ")
            )));
        }
        valid(*decision == Decision::Dismiss)?;
        Ok(None)
    }

    fn answer(mut self, db: &Connection, decision: Decision) -> Result<()> {
        require(self.answer.is_none())?;
        let mut session = self.session(db)?;
        if let Some(message) = self.selection(&decision)? {
            sessions::append(
                db,
                &mut session,
                TimelineEntryKind::SystemNotice {
                    code: None,
                    message,
                    severity: NoticeSeverity::Info,
                },
            )?;
        }
        self.answer = Some(decision);
        self.entry.rev = self.entry.rev.checked_add(1).ok_or(Error::Invalid)?;
        self.save(db)?;
        refresh_pending(db, &session.session_id)
    }
}

// Only validated selections can seed a private handoff. Notices are display text.
pub(in crate::transport::wire) fn answered_questions(
    db: &Connection,
    id: &SessionId,
    bot: &Bot,
) -> Result<std::collections::HashMap<TurnId, Vec<String>>> {
    let mut answers = std::collections::HashMap::new();
    for q in overflow::answers(db, id, &bot.bot_id)? {
        let Detail::BotQuestion {
            session_id,
            bot_id,
            turn_id: Some(turn),
            ..
        } = &q.entry.detail
        else {
            continue;
        };
        if q.queued.is_none()
            && session_id == id
            && bot_id == &bot.bot_id
            && q.entry.bot_id.as_ref() == Some(bot_id)
            && let Some(decision) = &q.answer
            && q.soul_rev.map_or_else(
                || bot.soul.updated_at_ms <= q.entry.created_at_ms,
                |rev| bot.soul.soul_rev == rev,
            )
            && q.visible(db)?
            && let Some(message) = q.selection(decision)?
        {
            answers
                .entry(turn.clone())
                .or_insert_with(Vec::new)
                .push(message);
        }
    }
    Ok(answers)
}

pub(super) fn entries(db: &Connection, resolved: bool) -> Result<Vec<NeedsYouEntry>> {
    let mut items = turns::approval::entries(db, resolved)?;
    let sql = if resolved {
        "SELECT body FROM wire_records WHERE kind='needs_you_entries'
         AND json_type(body,'$.halt_group') IS NULL ORDER BY rowid"
    } else {
        "SELECT body FROM wire_records INDEXED BY question_front WHERE kind='needs_you_entries'
         AND json_extract(body,'$.answer') IS NULL AND json_type(body,'$.halt_group') IS NULL ORDER BY rowid"
    };
    let mut stmt = db.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let mut bytes = 1; // Second bracket is covered by the first separator.
    while let Some(row) = rows.next()? {
        let q: Question = decode(row.get(0)?)?;
        if q.visible(db)? {
            bytes += json(&q.entry)?.len() + 1;
            items.push(q.entry);
            // Include the first non-fitting entry so capacity checks fail closed.
            if bytes > LIST_BYTES {
                break;
            }
        }
    }
    for suggestion in patrol::list(db, None, resolved)? {
        items.push(NeedsYouEntry {
            item_id: suggestion.suggestion_id.as_str().into(),
            title: suggestion.title.clone(),
            summary: suggestion.evidence_summary.clone(),
            severity: NeedsYouSeverity::Info,
            workspace_scope_id: suggestion.workspace_scope_id.clone(),
            bot_id: Some(suggestion.bot_id.clone()),
            requires_host_approval_receipt: false,
            rev: SafeU64::from_u32(if suggestion.status == Status::Pending {
                1
            } else {
                2
            }),
            created_at_ms: suggestion.created_at_ms,
            detail: Detail::LookAroundSuggestion { suggestion },
        });
    }
    items.extend(recovery::inbox(db, resolved)?);
    Ok(items)
}

pub(super) fn list(
    k: &Kernel,
    s: &Session,
    scope: Option<WorkspaceScopeId>,
    resolved: bool,
) -> Result<Vec<NeedsYouEntry>> {
    let hooks = k.pending_hooks(s)?;
    k.store.db.call(move |db| {
        if let Some(id) = &scope {
            workspace::generation(db, id)?;
        }
        let mut items = entries(db, resolved)?;
        for (id, summary) in hooks {
            items.push(NeedsYouEntry {
                item_id: summary.plan_id.as_str().into(),
                title: "Hook approval".into(),
                summary: "Review the pending hook plan".into(),
                severity: NeedsYouSeverity::High,
                workspace_scope_id: Some(id),
                bot_id: None,
                requires_host_approval_receipt: true,
                rev: SafeU64::from_u32(1),
                created_at_ms: safe(
                    summary
                        .expires_at_ms
                        .ok_or(Error::Invalid)?
                        .get()
                        .saturating_sub(30000),
                )?,
                detail: Detail::HookApproval { summary },
            });
        }
        overflow::project(db, &mut items, resolved)?;
        if scope.is_some() {
            items.retain(|i| i.workspace_scope_id == scope);
        }
        items.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then(a.item_id.as_str().cmp(b.item_id.as_str()))
        });
        Ok(items)
    })
}
pub(in crate::transport) fn needs_entry(
    k: &Kernel,
    s: &Session,
    id: &NeedsYouEntryId,
) -> Result<NeedsYouEntry> {
    list(k, s, None, false)?
        .into_iter()
        .find(|e| &e.item_id == id)
        .ok_or(Error::Denied)
}

pub(in crate::transport::wire) fn needs_resource(
    k: &Kernel,
    s: &Session,
    entry: &NeedsYouEntry,
) -> Result<[u8; 32]> {
    match &entry.detail {
        Detail::HookApproval { summary } => k.hook_resource(s, summary),
        Detail::RecoveryCheckpoint { entry } => {
            let checkpoint = entry.clone();
            k.store
                .db
                .call(move |db| recovery::resource(db, &checkpoint))
        }
        _ => Err(Error::Denied),
    }
}
pub(in crate::transport::wire) fn needs_decision(decision: &Decision) -> Result<[u8; 32]> {
    match decision {
        Decision::ConfirmRecovery {
            decision,
            new_command_id,
        } => receipts::digest(&(decision, new_command_id)),
        Decision::Approve | Decision::Deny | Decision::Dismiss => receipts::digest(decision),
        _ => Err(Error::Denied),
    }
}

pub(super) fn resolve(
    k: &Kernel,
    s: &Session,
    item_id: NeedsYouEntryId,
    decision: Decision,
    note: Option<String>,
    host_approval_receipt_id: Option<ApprovalReceiptId>,
) -> Result<A> {
    let entry = needs_entry(k, s, &item_id)?;
    if matches!(entry.detail, Detail::ToolApproval { .. }) {
        return Err(Error::Denied);
    }
    let grant = host_approval_receipt_id
        .as_ref()
        .map(|receipt| k.approve_needs(s, receipt, &entry, &decision, &note))
        .transpose()?;
    if entry.requires_host_approval_receipt && grant.is_none() {
        return Err(Error::Denied);
    }
    if let Some(value) = &note {
        clean(value)?;
    }
    match (entry.detail, decision) {
        (Detail::RecoveryCheckpoint { entry }, Decision::ConfirmRecovery { decision, .. }) => {
            let new_command_id = grant.as_ref().and_then(|g| g.new_command_id());
            k.resolve_with_grant(
                s,
                entry.command_id,
                entry.action_id,
                decision,
                new_command_id,
                grant,
            )?;
        }
        (Detail::HookApproval { summary }, Decision::Approve) => {
            k.authorize(s, s.subject(), Op::Run)?;
            let response = k.hook_with_grant(
                s,
                C::ExecuteApprovedScmHook {
                    plan_id: summary.plan_id,
                    worktree_id: summary.worktree_id,
                    expected_combined_digest: summary.combined_digest,
                    verified_identities: summary.hooks.into_iter().map(|h| h.identity).collect(),
                    hooks_enabled_by_user: summary.hooks_enabled_by_user,
                },
                grant,
            )?;
            match response {
                A::ScmHookExecuted {
                    outcome:
                        HookExecutionOutcome::ExecutedApproved { .. }
                        | HookExecutionOutcome::ExecutedWithHooksDisabled,
                } => {}
                A::ScmHookExecuted {
                    outcome: HookExecutionOutcome::OutcomeUnknown { .. },
                } => return Err(Error::OutcomeUnknown),
                _ => return Err(Error::Denied),
            }
        }
        (Detail::HookApproval { summary }, Decision::Deny) => {
            k.dismiss_hook(s, &summary, grant.ok_or(Error::Denied)?)?
        }
        (Detail::LookAroundSuggestion { suggestion }, Decision::Dismiss | Decision::Deny) => {
            k.store.db.write(move |db| {
                let mut current = LookAroundSuggestion::get(db, &suggestion.suggestion_id)?;
                require(current == suggestion && current.status == Status::Pending)?;
                current.status = Status::Dismissed;
                current.save(db)
            })?;
        }
        (Detail::LookAroundSuggestion { suggestion }, Decision::Approve) => {
            k.store
                .db
                .write(move |db| patrol::dispatch(db, suggestion.suggestion_id, None))?;
        }
        (Detail::BotQuestion { .. }, d) => {
            let id = item_id.clone();
            k.store
                .db
                .write(move |db| Question::get(db, &id)?.answer(db, d))?;
        }
        _ => return Err(Error::Denied),
    }
    Ok(A::NeedsYouResolved {
        receipt: NeedsYouResolutionReceipt {
            item_id,
            host_approval_receipt_id,
            resolved_at_ms: now()?,
        },
    })
}

pub(in crate::transport::wire) fn members_removed(
    db: &Connection,
    sessions: &[SessionId],
    bots: &[BotId],
) -> Result<()> {
    // Retire unanswered questions even in a currently hidden workspace generation.
    // Resolved answers and the append-only timeline are historical records.
    let mut affected = std::collections::BTreeSet::new();
    let bots_json = json(&bots)?;
    for session in sessions {
        if db.execute(
            "DELETE FROM wire_records INDEXED BY question_live WHERE kind='needs_you_entries'
             AND json_extract(body,'$.entry.detail.session_id')=? AND json_extract(body,'$.answer') IS NULL
             AND json_type(body,'$.halt_group') IS NOT 'null'
             AND json_extract(body,'$.entry.detail.bot_id') IN (SELECT value FROM json_each(?))",
            [session.as_str(), &bots_json],
        )? != 0 {
            affected.insert(session.clone());
        }
    }
    turns::approval::expire(db, Some(sessions), Some(bots), affected)
}

pub(in crate::transport::wire) fn refresh_pending(db: &Connection, id: &SessionId) -> Result<()> {
    let mut session = SessionSummary::get(db, id)?;
    session.has_needs_you = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_approvals WHERE session=? AND resolution IS NULL)",
        [id.as_str()],
        |r| r.get::<_, bool>(0),
    )? || overflow::pending(db, id)?;
    session.save(db)
}

pub(in crate::transport::wire) fn check_inbox(db: &Connection) -> Result<()> {
    let mut items = entries(db, false)?;
    if !overflow::project(db, &mut items, false)? {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Ok(())
}
