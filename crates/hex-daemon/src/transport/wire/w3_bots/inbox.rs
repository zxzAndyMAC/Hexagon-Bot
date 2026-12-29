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
    collect_entries(db, resolved, false)
}

fn collect_entries(db: &Connection, resolved: bool, for_query: bool) -> Result<Vec<NeedsYouEntry>> {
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
            if !for_query {
                bytes += json(&q.entry)?.len() + 1;
            }
            items.push(q.entry);
            // Include the first non-fitting entry so capacity checks fail closed.
            if bytes > LIST_BYTES {
                break;
            }
        }
    }
    if !resolved && db.table_exists(None, "ask_wizards")? {
        let mut pending = db.prepare(
            "SELECT wizard_id,workspace_scope_id FROM ask_wizards
             WHERE state IN ('pending','drafted') AND NOT EXISTS(
                 SELECT 1 FROM wire_records WHERE kind='needs_you_entries' AND id=wizard_id)
             ORDER BY rowid",
        )?;
        let mut rows = pending.query([])?;
        while let Some(row) = rows.next()? {
            let id = UuidV7::new(row.get::<_, String>(0)?);
            if let Some(w) = Wizard::visible(db, &id)? {
                let scope = row.get::<_, Option<String>>(1)?.map(WorkspaceScopeId::new);
                let entry = Wizard::entry(&w, scope)?;
                if !for_query {
                    bytes += json(&entry)?.len() + 1;
                }
                items.push(entry);
                if bytes > LIST_BYTES {
                    break;
                }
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
) -> Result<R> {
    let items = assemble(k, s, scope, resolved, true)?;
    fit_frame_vec(items, |entries| R::NeedsYouList { entries })
}

fn assemble(
    k: &Kernel,
    s: &Session,
    scope: Option<WorkspaceScopeId>,
    resolved: bool,
    for_query: bool,
) -> Result<Vec<NeedsYouEntry>> {
    let hooks = k.pending_hooks(s)?;
    k.store.db.call(move |db| {
        if let Some(id) = &scope {
            workspace::generation(db, id)?;
        }
        let mut items = collect_entries(db, resolved, for_query)?;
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
        // Deferred alerts enter only when the front fits. An overfull front must
        // still be scoped and sorted before selecting its visible query rows.
        if !for_query || json(&items)?.len() <= LIST_BYTES {
            overflow::project(db, &mut items, resolved)?;
        }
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
    assemble(k, s, None, false, false)?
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
            let wizard=k.store.db.write(move |db|{
                if db.prepare("SELECT 1 FROM ask_wizards WHERE needs_you_item_id=? AND state='expired_to_needs_you'")?.exists([id.as_str()])?{
                    require(d==Decision::Dismiss)?;
                    let wizard_id=UuidV7::new(id.as_str());
                    Wizard::update(db,C::CancelAskWizard{wizard_id:wizard_id.clone()})?;
                    return Ok(Some(wizard_id))
                }
                Question::get(db, &id)?.answer(db, d)?;
                Ok(None)
            })?;
            if let Some(key) = wizard {
                ask_wizard::wake(&key);
                k.changes.notify();
            }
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
    )? || overflow::pending(db, id)?
        || (db.table_exists(None, "ask_wizards")?
            && db.prepare_cached(
                "SELECT 1 FROM ask_wizards WHERE session_id=?1 AND state IN ('pending','drafted')
                 AND (generation IS NULL OR generation IN
                     (SELECT generation FROM workspace_sessions JOIN workspace_bindings USING(generation)
                      WHERE id=?1 AND scope=workspace_scope_id))",
            )?.exists([id.as_str()])?);
    session.save(db)
}

pub(in crate::transport::wire) fn check_inbox(db: &Connection) -> Result<()> {
    let mut items = entries(db, false)?;
    if !overflow::project(db, &mut items, false)? {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Ok(())
}

// Keep wizard persistence and the durable inbox projection on the same writer.
use AskWizardState as State;
use ask_wizard::{Input as WizardInput, Poll, Wizard};
use rusqlite::{OptionalExtension, params};

fn wizard_owner(
    db: &Connection,
    sid: &SessionId,
    bot: &BotId,
) -> Result<(Option<WorkspaceScopeId>, Option<String>)> {
    let session = SessionSummary::get(db, sid)?;
    workspace::check(db, &session)?;
    let member = match &session.target {
        SessionTarget::DirectBot { bot_id } => bot_id == bot,
        SessionTarget::GroupChat { group_id } => {
            Group::get(db, group_id)?.member_bot_ids.contains(bot)
        }
    };
    if !member || session.archived {
        return Err(Error::Denied);
    }
    let scope = session.workspace.scope_id().cloned();
    let generation = scope
        .as_ref()
        .map(|s| workspace::generation(db, s))
        .transpose()?;
    Ok((scope, generation))
}

fn validate_questions(
    questions: &[AskWizardQuestion],
    start: u64,
    timeout: Option<u64>,
    id: &UuidV7,
) -> Result<hex_core::AskWizard> {
    valid(json(&questions)?.len() <= 32 * 1024)?;
    let mut core = Vec::new();
    for q in questions {
        clean_identifier_token(&q.question_id, 48)?;
        check_question_text(&q.header, MAX_ASK_WIZARD_HEADER_BYTES)?;
        check_question_text(&q.prompt, MAX_ASK_WIZARD_TEXT_BYTES)?;
        valid(q.context_refs.len() <= MAX_WIZARD_CONTEXT_REFS)?;
        for r in &q.context_refs {
            w3_work::files::validate_rel_path(&r.rel_path)?;
            valid(
                r.line_start != Some(0)
                    && r.line_end
                        .is_none_or(|end| end >= r.line_start.unwrap_or(1)),
            )?;
            if let Some(label) = &r.label {
                check_question_text(label, 160)?;
            }
        }
        let mut options = Vec::new();
        for o in &q.options {
            clean_identifier_token(&o.option_id, 48)?;
            check_question_text(&o.label, MAX_ASK_WIZARD_TEXT_BYTES)?;
            if let Some(d) = &o.description {
                check_question_text(d, MAX_ASK_WIZARD_TEXT_BYTES)?;
            }
            options.push(hex_core::QuestionOption {
                option_id: o.option_id.clone(),
                label: o.label.clone(),
                recommended: o.recommended,
            });
        }
        core.push(hex_core::Question {
            question_id: q.question_id.clone(),
            prompt: q.prompt.clone(),
            options,
            multi_select: q.multi_select,
            allow_custom_text: q.allow_custom_text,
            context_refs: q.context_refs.iter().map(|r| r.rel_path.clone()).collect(),
        });
    }
    hex_core::AskWizard::new(id.as_str(), core, start, timeout).map_err(|_| Error::Invalid)
}

type StoredWizard = (AskWizardView, Option<WorkspaceScopeId>, Option<String>);

impl Wizard {
    fn stored(db: &Connection, id: &UuidV7) -> Result<Option<StoredWizard>> {
        let row=db.query_row("SELECT json_object('wizard_id',wizard_id,'session_id',session_id,'turn_id',turn_id,
            'bot_id',bot_id,'state',state,'questions',json(questions_json),'draft_answers',json(draft_answers_json),
            'created_at_ms',created_at_ms,'expires_at_ms',expires_at_ms,'updated_at_ms',updated_at_ms,
            'needs_you_item_id',needs_you_item_id),workspace_scope_id,generation FROM ask_wizards WHERE wizard_id=?",
            [id.as_str()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))).optional()?;
        let Some((raw, scope, generation)) = row else {
            return Ok(None);
        };
        Ok(Some((
            decode(raw)?,
            scope.map(WorkspaceScopeId::new),
            generation,
        )))
    }

    pub(in crate::transport::wire) fn get(
        db: &Connection,
        id: &UuidV7,
    ) -> Result<Option<AskWizardView>> {
        let Some((w, scope, generation)) = Self::stored(db, id)? else {
            return Ok(None);
        };
        let live = wizard_owner(db, &w.session_id, w.bot_id.as_ref().ok_or(Error::Denied)?)?;
        if live != (scope, generation) {
            return Err(Error::Denied);
        }
        Ok(Some(w))
    }

    pub(in crate::transport::wire) fn open(
        db: &Connection,
        sid: SessionId,
        scope: Option<WorkspaceScopeId>,
        bot: Option<BotId>,
        turn: Option<TurnId>,
        input: WizardInput,
    ) -> Result<(AskWizardView, bool)> {
        let mut active = turns::active(db, &sid)?.into_iter().filter(|t| {
            turn.as_ref().is_none_or(|id| id == &t.turn_id)
                && bot.as_ref().is_none_or(|id| id == &t.bot_id)
        });
        let current = active.next().ok_or(Error::Denied)?;
        require(active.next().is_none())?;
        let (bound, generation) = wizard_owner(db, &sid, &current.bot_id)?;
        require(bound == scope)?;
        if let Some(id) = input.wizard_id {
            let w = Self::get(db, &id)?.ok_or(Error::Denied)?;
            require(
                w.session_id == sid
                    && w.bot_id.as_ref() == Some(&current.bot_id)
                    && w.questions == input.questions
                    && (w.turn_id == current.turn_id
                        || w.state == State::ExpiredToNeedsYou
                        || w.needs_you_item_id.is_some()),
            )?;
            return Ok((w, false));
        }
        let ts = now()?;
        let id = UuidV7::new(fresh());
        let model = validate_questions(&input.questions, ts.get(), input.timeout_ms, &id)?;
        let expires = safe(model.expires_at_ms())?;
        db.execute("INSERT INTO ask_wizards(wizard_id,session_id,turn_id,bot_id,questions_json,created_at_ms,
            expires_at_ms,updated_at_ms,generation,workspace_scope_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?6,?8,?9)",
            params![id.as_str(),sid.as_str(),current.turn_id.as_str(),current.bot_id.as_str(),json(&input.questions)?,
                ts.get() as i64,expires.get() as i64,generation,scope.as_ref().map(|s|s.as_str())])?;
        let w = Self::get(db, &id)?.ok_or(Error::Stale)?;
        match (input.child_task_id, input.kind) {
            (Some(task), Some(kind)) => group_tasks::bubble(db, &w, task, kind)?,
            (None, None) => {}
            _ => return Err(Error::Invalid),
        }
        refresh_pending(db, &w.session_id)?;
        Ok((w, true))
    }

    pub(in crate::transport::wire) fn publish(db: &Connection, id: &UuidV7) -> Result<()> {
        let w = Self::get(db, id)?.ok_or(Error::Stale)?;
        if !w.state.is_terminal() {
            let session_id = w.session_id.clone();
            streams::emit(
                db,
                &StreamTopic::SessionTimeline {
                    session_id: session_id.clone(),
                },
                |seq| StreamPayload::SessionDelta {
                    delta: StreamDeltaEvent::QuestionWizardOpened {
                        session_id,
                        turn_id: w.turn_id.clone(),
                        wizard: Box::new(w),
                        seq,
                    },
                },
            )?;
        }
        Ok(())
    }

    pub(in crate::transport::wire) fn persist(
        db: &Connection,
        w: &mut AskWizardView,
    ) -> Result<()> {
        w.updated_at_ms = now()?;
        let state = serde_json::to_value(w.state).map_err(|_| Error::Invalid)?;
        require(db.execute("UPDATE ask_wizards SET state=?,draft_answers_json=?,needs_you_item_id=?,updated_at_ms=?
            WHERE wizard_id=? AND state NOT IN ('submitted','cancelled')",
            params![state.as_str().ok_or(Error::Invalid)?,json(&w.draft_answers)?,w.needs_you_item_id.as_ref().map(|i|i.as_str()),
              w.updated_at_ms.get() as i64,w.wizard_id.as_str()])?==1)?;
        if matches!(w.state, State::Submitted | State::Cancelled) {
            group_tasks::withdraw_wizard(db, &w.wizard_id)?;
            if let Some(id) = &w.needs_you_item_id {
                let q = Question::get(db, id)?;
                require(
                    id.as_str() == w.wizard_id.as_str()
                        && &q.entry.item_id == id
                        && q.entry.bot_id == w.bot_id
                        && matches!(&q.entry.detail, Detail::BotQuestion {
                        session_id, turn_id: Some(turn), bot_id, ..
                    } if session_id == &w.session_id && turn == &w.turn_id
                        && Some(bot_id) == w.bot_id.as_ref()),
                )?;
                q.answer(db, Decision::Dismiss)?;
            } else {
                refresh_pending(db, &w.session_id)?;
            }
        }
        let session_id = w.session_id.clone();
        streams::emit(
            db,
            &StreamTopic::SessionTimeline {
                session_id: session_id.clone(),
            },
            |seq| StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::QuestionWizardUpdated {
                    session_id,
                    wizard_id: w.wizard_id.clone(),
                    state: w.state,
                    needs_you_item_id: w.needs_you_item_id.clone(),
                    seq,
                },
            },
        )?;
        Ok(())
    }

    fn entry(w: &AskWizardView, scope: Option<WorkspaceScopeId>) -> Result<NeedsYouEntry> {
        let bot = w.bot_id.clone().ok_or(Error::Denied)?;
        let prompt = w.questions.first().ok_or(Error::Invalid)?.prompt.clone();
        Ok(NeedsYouEntry {
            item_id: NeedsYouEntryId::new(w.wizard_id.as_str()),
            title: "WaitingForHuman".into(),
            summary: prompt.clone(),
            severity: NeedsYouSeverity::Medium,
            workspace_scope_id: scope,
            bot_id: Some(bot.clone()),
            detail: Detail::BotQuestion {
                session_id: w.session_id.clone(),
                turn_id: Some(w.turn_id.clone()),
                bot_id: bot,
                question: prompt,
                options: vec![],
                allow_multiple: false,
            },
            requires_host_approval_receipt: false,
            rev: SafeU64::from_u32(1),
            created_at_ms: w.created_at_ms,
        })
    }

    fn expire(
        db: &Connection,
        w: &mut AskWizardView,
        scope: Option<WorkspaceScopeId>,
        generation: Option<String>,
    ) -> Result<()> {
        if w.state.is_terminal() {
            return Ok(());
        }
        let bot = w.bot_id.as_ref().ok_or(Error::Denied)?;
        let entry = Self::entry(w, scope)?;
        w.needs_you_item_id = Some(entry.item_id.clone());
        Question {
            entry,
            generation,
            answer: None,
            soul_rev: Bot::find(db, bot)?.map(|b| b.soul.soul_rev),
            queued: None,
            halt_group: None,
        }
        .save(db)?;
        w.state = State::ExpiredToNeedsYou;
        Self::persist(db, w)?;
        // The question was admitted before the wait. Never roll back its durable
        // handoff on a full frame. overflow::project exposes the bounded prefix
        // in row order and check_inbox still blocks new admissions until it drains.
        refresh_pending(db, &w.session_id)
    }

    pub(in crate::transport::wire) fn recover(db: &Connection) -> Result<()> {
        let mut stmt =
            db.prepare("SELECT wizard_id FROM ask_wizards WHERE state IN ('pending','drafted')")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            Self::poll(db, &UuidV7::new(id), Poll::Retired)?;
        }
        Ok(())
    }

    pub(in crate::transport::wire) fn poll(
        db: &Connection,
        id: &UuidV7,
        poll: Poll,
    ) -> Result<(Option<String>, bool)> {
        let (mut w, scope, generation) = Self::stored(db, id)?.ok_or(Error::Stale)?;
        let bot = w.bot_id.as_ref().ok_or(Error::Denied)?;
        // Retire under the original generation, never under a replacement binding.
        match wizard_owner(db, &w.session_id, bot) {
            Ok(owner) if owner.0 == scope && owner.1 == generation => {}
            Ok(_) | Err(Error::Denied | Error::Stale | Error::Rpc(ErrorCode::NotFound)) => {
                if !w.state.is_terminal() && SessionSummary::find(db, &w.session_id)?.is_some() {
                    Self::expire(db, &mut w, scope, generation)?;
                    db.execute(
                        "UPDATE wire_records SET body=json_set(body,'$.halt_group',NULL)
                         WHERE kind='needs_you_entries' AND id=?",
                        [id.as_str()],
                    )?;
                    group_tasks::withdraw_wizard(db, id)?;
                    refresh_pending(db, &w.session_id)?;
                }
                return Ok((None, true));
            }
            Err(e) => return Err(e),
        }
        if !w.state.is_terminal() {
            match poll {
                Poll::UserCancelled => {
                    w.state = State::Cancelled;
                    Self::persist(db, &mut w)?;
                }
                Poll::Retired if ask_wizard::defer_stop(&w)? => return Ok((None, true)),
                Poll::Waiting if now()? < w.expires_at_ms => {}
                _ => Self::expire(db, &mut w, scope, generation)?,
            }
        }
        Ok((Self::reply(db, &w)?, w.state.is_terminal()))
    }

    pub(in crate::transport::wire) fn reply(
        db: &Connection,
        w: &AskWizardView,
    ) -> Result<Option<String>> {
        let id = &w.wizard_id;
        let text = match w.state {
            State::Submitted => {
                let bubble = db
                    .query_row(
                        "SELECT answer_text FROM question_bubbles WHERE bubble_id=?",
                        [id.as_str()],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten();
                let bubble = bubble.filter(|_| {
                    w.questions.first().is_some_and(|first| {
                        !w.draft_answers
                            .iter()
                            .any(|a| a.question_id == first.question_id)
                    })
                });
                Some(json(
                    &serde_json::json!({"wizard_id":id,"answers":w.draft_answers,"answer_text":bubble}),
                )?)
            }
            State::Cancelled => Some(json(
                &serde_json::json!({"wizard_id":id,"state":"cancelled"}),
            )?),
            _ => None,
        };
        if let Some(text) = &text {
            hex_core::SecretRedactor::new()
                .inspect(text)
                .map_err(|_| Error::Denied)?;
        }
        Ok(text)
    }

    pub(in crate::transport::wire) fn finish_bubble(
        db: &Connection,
        id: &UuidV7,
        answered: bool,
    ) -> Result<()> {
        let mut w = Self::get(db, id)?.ok_or(Error::Denied)?;
        if answered && w.questions.len() > 1 {
            // A bubble displays just question one. Other answers still need an explicit submit.
            return Ok(());
        }
        w.draft_answers.clear();
        w.state = if answered {
            State::Submitted
        } else {
            State::Cancelled
        };
        Self::persist(db, &mut w)
    }

    pub(in crate::transport::wire) fn update(db: &Connection, c: C) -> Result<(A, bool)> {
        let (mut wizard, changed) = Self::prepare(db, c)?;
        if changed {
            Self::persist(db, &mut wizard)?;
        }
        Ok((A::AskWizardUpdated { wizard }, changed))
    }

    pub(in crate::transport::wire) fn prepare(
        db: &Connection,
        c: C,
    ) -> Result<(Box<AskWizardView>, bool)> {
        let (id, answers, state) = match c {
            C::SaveAskWizardDraft { wizard_id, answers } => (wizard_id, answers, State::Drafted),
            C::SubmitAskWizard { wizard_id, answers } => (wizard_id, answers, State::Submitted),
            C::CancelAskWizard { wizard_id } => (wizard_id, vec![], State::Cancelled),
            _ => return Err(Error::Invalid),
        };
        let mut w = Self::get(db, &id)?.ok_or(Error::Denied)?;
        if now()? >= w.expires_at_ms && state != State::Cancelled {
            let (scope, generation) =
                wizard_owner(db, &w.session_id, w.bot_id.as_ref().ok_or(Error::Denied)?)?;
            Self::expire(db, &mut w, scope, generation)?;
        }
        // Expiry closes chat drafts. NeedsYou owns the persisted handoff until settlement.
        require(state != State::Drafted || !w.state.is_terminal())?;
        let settled = matches!(w.state, State::Submitted | State::Cancelled);
        if state != State::Cancelled {
            // Validate the resumed answers independently of the elapsed chat deadline.
            // An explicit response to a bubble can only settle question one.
            let bubble = if state == State::Submitted {
                db.query_row(
                    "SELECT state IN ('answered_by_parent','answered_by_human') AND answer_text IS NOT NULL
                     FROM question_bubbles WHERE bubble_id=?",
                    [id.as_str()],
                    |r| r.get::<_,bool>(0),
                ).optional()?
            } else {
                None
            };
            let use_bubble = bubble == Some(true)
                && w.questions.first().is_some_and(|first| {
                    !answers.iter().any(|a| a.question_id == first.question_id)
                });
            let questions = if use_bubble {
                w.questions.get(1..).ok_or(Error::Denied)?
            } else {
                &w.questions
            };
            let mut fsm = validate_questions(questions, 0, None, &id)?;
            if use_bubble {
                require(!questions.is_empty())?
            }
            let previous = if bubble.is_some() {
                &[][..]
            } else {
                w.draft_answers.as_slice()
            };
            for batch in [previous, &answers] {
                let mut seen = std::collections::HashSet::new();
                for a in batch {
                    valid(seen.insert(&a.question_id))?;
                    if let Some(t) = &a.custom_text {
                        clean_optional_catalog_text(t, MAX_ASK_WIZARD_TEXT_BYTES, true)?;
                    }
                    let custom = a.custom_text.as_ref().is_some_and(|s| !s.is_empty())
                        && a.selected_option_ids.is_empty();
                    let draft = hex_core::DraftAnswer {
                        selected: a.selected_option_ids.clone(),
                        custom_text: a.custom_text.clone(),
                        use_custom: custom,
                    };
                    fsm.save(id.as_str(), &a.question_id, draft, 0)
                        .map_err(|_| Error::Invalid)?;
                }
            }
            if state == State::Submitted {
                fsm.submit(id.as_str(), 0).map_err(|_| Error::Invalid)?;
            }
            let validated: Vec<_> = fsm
                .drafts()
                .iter()
                .map(|(id, a)| AskWizardDraftAnswer {
                    question_id: id.clone(),
                    selected_option_ids: a.selected.clone(),
                    custom_text: a.custom_text.clone(),
                })
                .collect();
            hex_core::SecretRedactor::new()
                .inspect(&json(&validated)?)
                .map_err(|_| Error::Denied)?;
            require(!settled || validated == w.draft_answers)?;
            w.draft_answers = validated;
        }
        if settled {
            require(w.state == state)?;
        } else {
            if w.state == State::ExpiredToNeedsYou {
                require(w.needs_you_item_id.is_some())?;
            }
            w.state = state;
        }
        Ok((Box::new(w), !settled))
    }

    pub(in crate::transport::wire) fn settle_resume(
        db: &Connection,
        expected: &AskWizardView,
    ) -> Result<(A, bool)> {
        let (mut wizard, changed) = Self::prepare(
            db,
            C::SubmitAskWizard {
                wizard_id: expected.wizard_id.clone(),
                answers: expected.draft_answers.clone(),
            },
        )?;
        if changed {
            require(*wizard == *expected)?;
            let bot = wizard.bot_id.as_ref().ok_or(Error::Denied)?;
            let parse = |id: &str| uuid::Uuid::try_parse(id).map_err(|_| Error::Denied);
            require(
                db.prepare("SELECT 1 FROM turns WHERE id=? AND session_id=? AND bot_id=?")?
                    .exists(params![
                        parse(wizard.turn_id.as_str())?,
                        parse(wizard.session_id.as_str())?,
                        parse(bot.as_str())?,
                    ])?,
            )?;
            if let Some(id) = &wizard.needs_you_item_id {
                let q = Question::get(db, id)?;
                require(q.soul_rev == Some(Bot::get(db, bot)?.soul.soul_rev))?;
            }
            Self::persist(db, &mut wizard)?;
        }
        Ok((A::AskWizardUpdated { wizard }, changed))
    }
}
