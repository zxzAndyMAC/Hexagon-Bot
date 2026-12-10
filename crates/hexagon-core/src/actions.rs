//! Durable tool actions (reliability 08 / D05). An execution intent is not proof
//! of success or failure. False uncertainty costs a reconciliation; false success
//! or retry can duplicate an unreviewed side effect. Bias toward uncertainty.

use crate::action_timing::{boundary, Boundary};
use crate::db::Db;
use crate::tools::{CallOutcome, ToolContext, ToolError};
use crate::trace::EventKind;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

#[derive(Debug)]
pub(crate) struct Action {
    pub id: String,
    pub agent_id: String,
    pub stage_run_id: Option<String>,
    pub request_id: Option<i64>,
    pub tool: String,
    pub mcp_generation: Option<String>,
    pub input: Value,
    pub state: String,
    pub question_id: Option<String>,
    output: Option<String>,
    error: Option<String>,
}

pub(crate) fn get(db: &Db, project: &str, id: &str) -> Result<Action, ToolError> {
    db.conn()
        .query_row(
            "SELECT id,agent_id,stage_run_id,request_id,tool,input_json,state,question_id,output_json,error,mcp_generation
         FROM tool_actions WHERE project_id=?1 AND id=?2",
            [project, id],
            |r| {
                let input: String = r.get(5)?;
                Ok(Action {
                    id: r.get(0)?,
                    agent_id: r.get(1)?,
                    stage_run_id: r.get(2)?,
                    request_id: r.get(3)?,
                    tool: r.get(4)?,
                    input: serde_json::from_str(&input).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            5,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?,
                    state: r.get(6)?,
                    question_id: r.get(7)?,
                    output: r.get(8)?,
                    error: r.get(9)?,
                    mcp_generation: r.get(10)?,
                })
            },
        )
        .map_err(Into::into)
}

fn identity(ctx: &ToolContext, seq: &str) -> String {
    json!([ctx.project_id, ctx.agent_id, ctx.stage_run_id, seq]).to_string()
}

pub(crate) fn id_for_seq(db: &Db, ctx: &ToolContext, seq: &str) -> rusqlite::Result<String> {
    db.conn().query_row(
        "SELECT id FROM tool_actions WHERE identity=?1",
        [identity(ctx, seq)],
        |r| r.get(0),
    )
}

pub(crate) fn prepare(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    seq: Option<&str>,
) -> Result<Action, ToolError> {
    prepare_bound(db, ctx, tool, input, seq, None)
}

pub(crate) fn prepare_bound(
    db: &Db,
    ctx: &ToolContext,
    tool: &str,
    input: &Value,
    seq: Option<&str>,
    generation: Option<&str>,
) -> Result<Action, ToolError> {
    let nonce;
    let seq = match seq {
        Some(s) => s,
        None => {
            nonce = format!("direct:{}", db.next_id("action_call")?);
            &nonce
        }
    };
    let identity = identity(ctx, seq);
    let canonical = input.to_string();
    let id = format!("action{}", db.next_id("action")?);
    // New model dispatches use [request event id, provider tool-call id]. Legacy
    // explicit seq callers remain supported without fabricating a request id.
    let request: Option<(i64, String)> = serde_json::from_str(seq).ok();
    db.conn().execute("INSERT OR IGNORE INTO tool_actions
        (id,identity,project_id,agent_id,stage_run_id,request_id,tool_call_id,tool,input_json,input_digest,state,mcp_generation)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending',?11)",
        rusqlite::params![id,identity,ctx.project_id,ctx.agent_id,ctx.stage_run_id,request.as_ref().map(|r| r.0),
            request.as_ref().map(|r| r.1.as_str()).unwrap_or(seq),tool,canonical,format!("{:016x}",crate::tools::fnv64(&canonical)),generation])?;
    let id: String = db.conn().query_row(
        "SELECT id FROM tool_actions WHERE identity=?1",
        [&identity],
        |r| r.get(0),
    )?;
    let action = get(db, &ctx.project_id, &id)?;
    // The digest is an index aid, not an authorization proof: compare canonical
    // input too, so a hash collision cannot substitute a different operation.
    if action.tool != tool || action.input != *input {
        return Err(ToolError::BadInput(
            "action identity reused with different parameters".into(),
        ));
    }
    Ok(action)
}

pub(crate) fn replay(action: &Action) -> Result<Option<CallOutcome>, ToolError> {
    match action.state.as_str() {
        "succeeded" => Ok(Some(CallOutcome::Done(
            serde_json::from_str(action.output.as_deref().unwrap_or("null"))
                .map_err(|_| ToolError::Exec("stored action result is invalid".into()))?,
        ))),
        "denied" => Ok(Some(CallOutcome::Denied(
            action
                .error
                .clone()
                .unwrap_or_else(|| "authorization denied".into()),
        ))),
        "failed" => Err(ToolError::Exec(
            action
                .error
                .clone()
                .unwrap_or_else(|| "action failed".into()),
        )),
        "unknown" => Err(ToolError::OutcomeUnknown(action.id.clone())),
        "executing" => Err(ToolError::ActionInProgress(action.id.clone())),
        "pending" if action.question_id.is_some() => Ok(Some(CallOutcome::Asked(
            action.question_id.clone().unwrap(),
        ))),
        _ => Ok(None),
    }
}

/// C04: the owner decision is the complete effect of this private receipt.
/// Keep it in the same transaction as the immutable PermissionAllowed event.
pub(crate) fn finish_computer_approval(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
) -> Result<(), ToolError> {
    let changed=db.conn().execute("UPDATE tool_actions SET state='succeeded',output_json='{}' WHERE id=?1 AND project_id=?2 AND agent_id=?3 AND tool=?4 AND state='pending'",rusqlite::params![id,ctx.project_id,ctx.agent_id,crate::computer_approval::RECEIPT])?;
    if changed != 1 {
        return Err(ToolError::NotExecuted(
            "approval receipt unavailable".into(),
        ));
    }
    boundary(db, ctx, id, Boundary::Settled);
    Ok(())
}

pub(crate) fn authorize(db: &Db, ctx: &ToolContext, id: &str) -> Result<(), ToolError> {
    let changed = db.conn().execute("UPDATE tool_actions SET state='authorized' WHERE project_id=?1 AND id=?2 AND state='pending'", [&ctx.project_id,id])?;
    if changed == 1 {
        boundary(db, ctx, id, Boundary::Granted);
    }
    Ok(())
}

pub(crate) fn set_question(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    qid: &str,
) -> Result<(), ToolError> {
    db.conn().execute(
        "UPDATE tool_actions SET question_id=?1 WHERE project_id=?2 AND id=?3 AND state='pending'",
        [qid, &ctx.project_id, id],
    )?;
    Ok(())
}

pub(crate) fn start(db: &Db, ctx: &ToolContext, id: &str) -> Result<(), ToolError> {
    let tx = ctx
        .saved_permission_admission
        .as_ref()
        .map(|_| {
            rusqlite::Transaction::new_unchecked(
                db.conn(),
                rusqlite::TransactionBehavior::Immediate,
            )
        })
        .transpose()?;
    saved_permission_admission(db, ctx)?;
    let n = db.conn().execute("UPDATE tool_actions SET state='executing' WHERE project_id=?1 AND id=?2 AND state='authorized'", [&ctx.project_id,id])?;
    if n != 1 {
        return Err(ToolError::ActionInProgress(id.into()));
    }
    let action = get(db, &ctx.project_id, id)?;
    if action.tool == "web_search" {
        // Ordinary Allow dispatches have no permission card, but still need a
        // durable backend receipt so reopen recovery can charge only a proven
        // DeepSeek action rather than guessing from legacy state.
        let search_backend = ctx.websearch.as_ref().map(|backend| backend.name());
        db.append_event(
            &ctx.project_id,
            EventKind::System,
            json!({"kind":"tool_execution_started","action_id":id,"tool":action.tool,
                "search_backend":search_backend}),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    #[cfg(test)]
    checkpoint(CrashPoint::Intent);
    Ok(())
}

// Test3/04: a false refusal preserves recovery; a false acceptance can
// start an obsolete side effect. Both first claims and keyed resends fail closed.
fn saved_permission_admission(db: &Db, ctx: &ToolContext) -> Result<(), ToolError> {
    if let Some(admission) = &ctx.saved_permission_admission {
        // Test3/04 review: a stop committed during target verification wins
        // against this execution claim. Later stops apply to the in-flight action.
        let stopped = crate::orchestra::is_paused(db, &ctx.project_id)
            .map_err(|error| ToolError::NotExecuted(error.to_string()))?
            || db.conn().query_row(
                "SELECT status='sleeping' FROM agents WHERE project_id=?1 AND id=?2",
                [&ctx.project_id, &ctx.agent_id],
                |row| row.get::<_, bool>(0),
            )?;
        let current = db.active_stage_run(&ctx.project_id)?.map(|run| run.id);
        let slot: Option<String> = db.conn().query_row(
            "SELECT model_slot FROM agents WHERE project_id=?1 AND id=?2",
            [&ctx.project_id, &ctx.agent_id],
            |row| row.get(0),
        )?;
        if stopped
            || current != ctx.stage_run_id
            || activation_superseded(db, &ctx.project_id, &ctx.agent_id, admission.root_turn_id)?
        {
            return Err(ToolError::NotExecuted(
                "original task stopped or superseded before execution".into(),
            ));
        }
        if crate::provider_config::resolve_slot(
            &admission.slots.read().unwrap(),
            slot.as_deref().unwrap_or("default"),
        )
        .is_none()
        {
            return Err(ToolError::NotExecuted(
                "original task model unavailable before execution".into(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn activation_superseded(
    db: &Db,
    project: &str,
    agent: &str,
    root: i64,
) -> rusqlite::Result<bool> {
    db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND agent_id=?2
         AND id>?3 AND (kind='fastpath_dispatched' OR
           (kind='turn_started' AND COALESCE(json_extract(payload,'$.subagent'),0)=0
            AND json_extract(payload,'$.resume_from_turn_id') IS NULL)))",
        rusqlite::params![project, agent, root],
        |row| row.get(0),
    )
}

pub(crate) fn denied(db: &Db, ctx: &ToolContext, id: &str, reason: &str) -> Result<(), ToolError> {
    let n = db.conn().execute("UPDATE tool_actions SET state='denied',error=?1 WHERE project_id=?2 AND id=?3 AND state IN ('pending','authorized')", [reason,&ctx.project_id,id])?;
    if n > 0 {
        boundary(db, ctx, id, Boundary::Stopped);
        clear_ready_card(db, ctx, id)?;
    }
    Ok(())
}

pub(crate) fn finish(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    result: &Result<Value, ToolError>,
    uncertain: bool,
    timing: &crate::action_timing::Mark,
    board_source: Option<&str>,
) -> Result<i64, ToolError> {
    let started = std::time::Instant::now();
    #[cfg(test)]
    checkpoint(CrashPoint::Effect);
    let state = if uncertain {
        "unknown"
    } else if result.is_ok() {
        "succeeded"
    } else {
        "failed"
    };
    let action = get(db, &ctx.project_id, id)?;
    // Desktop ticket 07: retain a clearable local evidence path, not duplicate
    // screenshot bytes in both tool_actions and immutable trace payloads.
    let persisted = result
        .as_ref()
        .ok()
        .map(|v| crate::desktop::actions::persisted_result(&action.tool, v));
    let output = persisted.as_ref().map(Value::to_string);
    let error = result.as_ref().err().map(ToString::to_string);
    let tx = db.conn().unchecked_transaction()?;
    let n = db.conn().execute("UPDATE tool_actions SET state=?1,output_json=?2,error=?3,task_board_source=?6 WHERE project_id=?4 AND id=?5 AND state='executing'",
        rusqlite::params![state,output,error,ctx.project_id,id,board_source])?;
    if n != 1 {
        return Err(ToolError::OutcomeUnknown(id.into()));
    }
    crate::action_timing::record(db, ctx, id, timing.clone());
    // Ticket 24: bind only a successful native execution's private observation.
    // Reconciliation and plugin-returned JSON cannot manufacture this receipt.
    let native_effect = if uncertain {
        None
    } else {
        result.as_ref().ok().and_then(|output| {
            crate::tools::effects::receipt(ctx, id, &action.tool, &action.input, output)
        })
    };
    let mut receipt = json!({"action_id":id,"tool":action.tool,"execution_ms":timing.execution_ms(),"native_effect":native_effect,"ok":if uncertain {None} else {Some(result.is_ok())},
            "state":state,"result":{"tool":action.tool,"output":persisted.as_ref(),"error":error,
                "code":result.as_ref().err().map(crate::errcode::ErrorCode::code)}});
    if let Some(source) = board_source {
        receipt["task_board_source"] = json!(source);
    }
    let confirmed_event = db.append_event(
        &ctx.project_id,
        EventKind::ToolResult,
        receipt,
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
    )?;
    clear_ready_card(db, ctx, id)?;
    if uncertain {
        let code = result.as_ref().err().map(crate::errcode::ErrorCode::code);
        expose_unknown(db, ctx, id, &action.tool, code.as_deref(), started)?;
    }
    // DeepSeek search usage belongs to the same action transaction as its
    // ToolResult. This is the sole owner for ordinary, approved, and resumed
    // dispatches; post-turn callers must not append duplicate fee facts.
    if action.tool == "web_search"
        && ctx
            .websearch
            .as_ref()
            .is_some_and(|backend| backend.name() == "deepseek")
    {
        match result {
            Ok(output) => crate::usage::record_search_success_for_action(
                db,
                ctx,
                Some(id),
                output["results"]
                    .as_array()
                    .is_some_and(|results| !results.is_empty()),
            )?,
            Err(ToolError::OutcomeUnknown(_)) => {
                crate::usage::record_search_outcome_for_action(db, ctx, Some(id), true)?
            }
            Err(ToolError::SupplierRejected { .. }) => {
                crate::usage::record_search_outcome_for_action(db, ctx, Some(id), false)?
            }
            Err(_) => {}
        }
    }
    tx.commit()?;
    Ok(confirmed_event)
}

pub(crate) fn expose_unknown(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    tool: &str,
    error_code: Option<&str>,
    started: std::time::Instant,
) -> Result<(), ToolError> {
    let key = format!("unknown:{id}");
    if let Some(card) = crate::cards::find_by_idem(db, &ctx.agent_id, &key)? {
        if card.state != crate::cards::CardState::Queued {
            crate::cards::requeue_action_recovery(db, &card.id)?;
        }
    } else {
        crate::cards::enqueue(
            db,
            &ctx.project_id,
            Some(&ctx.agent_id),
            crate::cards::CardKind::Recovery,
            // Test3/13: the card names the real tool and the error class; the
            // raw error text stays in the trace (technical evidence, folded).
            json!({"sub":"tool_outcome_unknown","action_id":id,"stage_run_id":ctx.stage_run_id,
                "tool":tool,"error_code":error_code}),
            Some(&key),
        )?;
    }
    // An Action id is only a durable intent, not proof that this producer may
    // navigate to it. Validate ownership and the persisted tool event in the
    // same project DB before emitting a clickable reference; guessing across
    // p1 reuse would cost a false-positive side effect during investigation.
    let reference = validated_diag_reference(db, ctx, id);
    crate::diag::note_scoped_with_reference(
        crate::diag::current_scope().as_ref(),
        reference,
        crate::diag::CLASS_REJECT,
        true,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "tool_action",
        "outcome_unknown",
        started,
    );
    Ok(())
}

fn validated_diag_reference(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
) -> Option<crate::diag::DiagReference> {
    let action = get(db, &ctx.project_id, id).ok()?;
    if action.agent_id != ctx.agent_id || action.stage_run_id != ctx.stage_run_id {
        return None;
    }
    let event: Option<(i64, String)> = db
        .conn()
        .query_row(
            "SELECT id, json_extract(payload,'$.tool') FROM events
             WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3
               AND kind IN ('tool_called','tool_result')
               AND json_extract(payload,'$.action_id')=?4
             ORDER BY id DESC LIMIT 1",
            rusqlite::params![ctx.project_id, ctx.agent_id, ctx.stage_run_id, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    validated_event_reference(id, &action.tool, event)
}

fn validated_event_reference(
    id: &str,
    action_tool: &str,
    event: Option<(i64, String)>,
) -> Option<crate::diag::DiagReference> {
    let (event_id, event_tool) = event?;
    // An event for the same action id is not sufficient: legacy/corrupt rows
    // can reuse ids across tools. Only the action's own tool is a trusted
    // navigation target; otherwise omit the reference (false negatives cost
    // one manual lookup, false positives can hide an unrelated side effect).
    if event_tool != action_tool {
        return None;
    }
    Some(crate::diag::DiagReference::Action {
        id: id.to_owned(),
        event_id: Some(event_id),
    })
}

#[cfg(test)]
mod diagnostic_reference_tests {
    use super::validated_event_reference;

    #[test]
    fn action_reference_requires_matching_current_tool_event() {
        assert!(validated_event_reference("a", "fs_write", None).is_none());
        assert!(validated_event_reference("a", "fs_write", Some((7, "bash".into()))).is_none());
        let reference = validated_event_reference("a", "fs_write", Some((7, "fs_write".into())));
        assert!(matches!(
            reference,
            Some(crate::diag::DiagReference::Action {
                event_id: Some(7),
                ..
            })
        ));
    }
}

/// Called by Workbench startup or D10 explicit evaluation recovery holding the
/// exclusive driver/work leases. Read-only/control opens never recover live work.
pub(crate) fn recover(db: &Db, project: &str) -> Result<(), ToolError> {
    let started = std::time::Instant::now();
    if let Err(e) = crate::action_timing::recover(db, project) {
        log::debug!("action timing recovery unavailable: {e}");
    }
    migrate_legacy_cards(db, project)?;
    let ids: Vec<String> = {
        let mut st = db.conn().prepare(
            "SELECT id FROM tool_actions WHERE project_id=?1 AND state IN ('executing','unknown','authorized') AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=tool_actions.id)",
        )?;
        let rows = st
            .query_map([project], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        rows
    };
    for id in ids {
        let action = get(db, project, &id)?;
        // Only a new execution-start receipt can prove which frozen search
        // backend owned this action. Legacy rows without that receipt stay
        // unknown without inventing a DeepSeek fee fact.
        let search_backend: Option<String> = db
            .conn()
            .query_row(
                "SELECT CASE WHEN json_type(payload,'$.search_backend')='text'
                         THEN json_extract(payload,'$.search_backend') ELSE NULL END
                 FROM events
                 WHERE project_id=?1 AND kind='system'
                   AND json_extract(payload,'$.kind')='tool_execution_started'
                   AND json_extract(payload,'$.action_id')=?2
                 ORDER BY id DESC LIMIT 1",
                rusqlite::params![project, id],
                // Old receipts and ordinary non-search starts legitimately
                // carry JSON null; preserve that as an absent binding rather
                // than rejecting Workbench reopen (R02 review, D05).
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let ctx = ToolContext {
            project_id: project.into(),
            agent_id: action.agent_id,
            stage_run_id: action.stage_run_id,
            ..Default::default()
        };
        let tx = db.conn().unchecked_transaction()?;
        let recovered_retry = action.state == "authorized" && is_retry(db, &id)?;
        // D05 / review11: an unsent retry does not prove the original action
        // was unexecuted. Recover it as unknown, never as a first-send ready card.
        if action.state == "executing" || recovered_retry {
            db.conn()
                .execute("UPDATE tool_actions SET state='unknown' WHERE id=?1", [&id])?;
            db.append_event(project,EventKind::ToolResult,json!({"action_id":id,"tool":action.tool,"state":"unknown","ok":null,"discovery":true,"result":{"error":"execution interrupted; outcome requires reconciliation"}}),Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
            if action.tool == "web_search" && search_backend.as_deref() == Some("deepseek") {
                crate::usage::record_search_outcome_for_action(db, &ctx, Some(&id), true)?;
            }
        }
        if action.state == "authorized" && !recovered_retry {
            expose_ready(db, &ctx, &id)?;
        } else {
            // Every interrupted intent supersedes a prior ready card, including
            // a first execution resumed from an earlier authorization crash.
            clear_ready_card(db, &ctx, &id)?;
            expose_unknown(db, &ctx, &id, &action.tool, Some("interrupted"), started)?;
        }
        tx.commit()?;
    }
    Ok(())
}

/// test3/04: a saved permission can wait for pause/model repair without losing
/// its original action or pretending that an already sent action is unsent.
pub(crate) fn expose_ready(db: &Db, ctx: &ToolContext, id: &str) -> Result<(), ToolError> {
    if get(db, &ctx.project_id, id)?.state != "authorized" || is_retry(db, id)? {
        return Ok(());
    }
    let key = format!("ready:{id}");
    if !crate::cards::find_by_idem(db, &ctx.agent_id, &key)?.is_some_and(|card| {
        card.project_id == ctx.project_id && card.state == crate::cards::CardState::Queued
    }) {
        crate::cards::enqueue(
            db,
            &ctx.project_id,
            Some(&ctx.agent_id),
            crate::cards::CardKind::Recovery,
            json!({"sub":"tool_action_ready","action_id":id,"stage_run_id":ctx.stage_run_id}),
            Some(&key),
        )?;
    }
    Ok(())
}

pub(crate) fn fail_authorized(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    reason: &str,
) -> Result<(), ToolError> {
    // test3/04: the host rejects this unsent action after task/target validation.
    // CAS must never erase a concurrent execution's uncertain outcome.
    let tx = db.conn().unchecked_transaction()?;
    let changed = db.conn().execute(
        "UPDATE tool_actions SET state='failed',error=?3 WHERE project_id=?1 AND id=?2 AND state='authorized'",
        rusqlite::params![ctx.project_id,id,reason],
    )?;
    if changed == 1 {
        boundary(db, ctx, id, Boundary::Stopped);
        let action = get(db, &ctx.project_id, id)?;
        db.append_event(&ctx.project_id, EventKind::ToolResult,
            json!({"action_id":id,"tool":action.tool,"state":"failed","ok":false,"error":reason,"reason":"saved_permission_not_executed"}),
            Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
        clear_ready_card(db, ctx, id)?;
    }
    tx.commit()?;
    Ok(())
}

fn migrate_legacy_cards(db: &Db, project: &str) -> Result<(), ToolError> {
    let started = std::time::Instant::now();
    let ids = crate::cards::legacy_permission_ids(db, project)?;
    for qid in ids {
        let card = crate::cards::get(db, &qid)?;
        let ctx = ToolContext {
            project_id: project.into(),
            agent_id: card.agent_id.unwrap_or_default(),
            ..Default::default()
        };
        let tx = db.conn().unchecked_transaction()?;
        let action = prepare(
            db,
            &ctx,
            card.payload["tool"].as_str().unwrap_or("legacy_unknown"),
            &card.payload["raw_input"],
            Some(&format!("legacy:{qid}")),
        )?;
        set_question(db, &ctx, &action.id, &qid)?;
        crate::cards::annotate(db, &qid, &[("action_id", json!(action.id))])?;
        if card.state != crate::cards::CardState::Queued {
            let denied: bool = db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND kind='permission_denied' AND json_extract(payload,'$.question_id')=?2)",
                [project,&qid],|r|r.get(0))?;
            if denied {
                self::denied(db, &ctx, &action.id, "(owner): owner denied")?;
            } else {
                // reliability 08: an adjacent tool_result cannot identify a legacy
                // action. Keep history and require reconciliation, never backfill success.
                db.conn().execute(
                    "UPDATE tool_actions SET state='unknown' WHERE id=?1",
                    [&action.id],
                )?;
                expose_unknown(
                    db,
                    &ctx,
                    &action.id,
                    &action.tool,
                    Some("legacy_unconfirmed"),
                    started,
                )?;
            }
        }
        tx.commit()?;
    }
    Ok(())
}

fn clear_ready_card(db: &Db, ctx: &ToolContext, id: &str) -> Result<(), ToolError> {
    crate::cards::answer_queued_where(
        db,
        &ctx.project_id,
        crate::cards::CardKind::Recovery,
        "action_id",
        id,
        "action_result",
    )?;
    Ok(())
}

pub(crate) fn ensure_clear(db: &Db, ctx: &ToolContext) -> Result<(), ToolError> {
    ensure_clear_except(db, ctx, "")
}

pub(crate) fn ensure_clear_except(
    db: &Db,
    ctx: &ToolContext,
    allowed: &str,
) -> Result<(), ToolError> {
    let started = std::time::Instant::now();
    // reliability 08: another instance may work independently. Explicitly
    // resuming a proven-unstarted authorization must not deadlock against a
    // second unstarted authorization after a concurrent-child crash. Unknown
    // effects still block every resume; fresh actions also wait for ready ones.
    let resuming: bool = db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_actions WHERE project_id=?1 AND agent_id=?2 AND id=?3 AND state='authorized')",
        [&ctx.project_id, &ctx.agent_id, allowed], |r| r.get(0))?;
    let blocked: Option<(String,String)> = db.conn().query_row("SELECT id,state FROM tool_actions WHERE project_id=?1 AND (agent_id=?2 OR agent_id='') AND ((state='unknown' AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=tool_actions.id)) OR (state='authorized' AND NOT ?4) OR (state='pending' AND EXISTS(SELECT 1 FROM action_resolutions r WHERE r.next_action_id=tool_actions.id))) AND id<>?3 ORDER BY state='unknown' DESC,id LIMIT 1",
        rusqlite::params![ctx.project_id,ctx.agent_id,allowed,resuming],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    if let Some((_, state)) = &blocked {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "tool_action_gate",
            if state == "authorized" {
                "action_ready_blocks_chain"
            } else {
                "unknown_blocks_chain"
            },
            started,
        );
    }
    match blocked {
        Some((id, state)) if state == "authorized" => Err(ToolError::ActionReady(id)),
        Some((id, _)) => Err(ToolError::OutcomeUnknown(id)),
        None => Ok(()),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrashPoint {
    Authorization,
    Intent,
    Effect,
}
#[cfg(test)]
thread_local! { static CRASH: std::cell::Cell<Option<CrashPoint>> = const { std::cell::Cell::new(None) }; }
#[cfg(test)]
pub(crate) fn crash_at(point: CrashPoint) {
    CRASH.set(Some(point));
}
#[cfg(test)]
pub(crate) fn checkpoint(point: CrashPoint) {
    if CRASH.get() == Some(point) {
        CRASH.set(None);
        panic!("synthetic action crash");
    }
}

/// D05: retain the earlier unknown event and append receipt evidence. Only a
/// trusted observation changes the current result; an owner's guess cannot.
pub(crate) fn record_reconciliation(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    observed: crate::tools::Reconciliation,
) -> Result<CallOutcome, ToolError> {
    use crate::tools::Reconciliation;
    let started = std::time::Instant::now();
    let (state, output, evidence) = match observed {
        Reconciliation::Unresolved { evidence } => ("unknown", None, evidence),
        Reconciliation::Succeeded { output, evidence } => ("succeeded", Some(output), evidence),
        Reconciliation::NotExecuted { evidence } => ("failed", None, evidence),
    };
    if evidence.trim().is_empty() {
        return Err(ToolError::OutcomeUnknown(id.into()));
    }
    let tx = db.conn().unchecked_transaction()?;
    let n = db.conn().execute("UPDATE tool_actions SET state=?1,output_json=?2 WHERE project_id=?3 AND id=?4 AND state='unknown' AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=?4)",
        rusqlite::params![state, output.as_ref().map(Value::to_string), ctx.project_id, id])?;
    if n == 0 {
        return replay(&get(db, &ctx.project_id, id)?)?
            .ok_or_else(|| ToolError::OutcomeUnknown(id.into()));
    }
    let action = get(db, &ctx.project_id, id)?;
    db.append_event(&ctx.project_id, EventKind::ToolResult,
        json!({"action_id":id,"tool":action.tool,"state":state,"ok":match state { "succeeded"=>Some(true), "failed"=>Some(false), _=>None },"reconciliation_evidence":evidence,"result":{"tool":action.tool,"output":output}}),
        Some(&ctx.agent_id), ctx.stage_run_id.as_deref())?;
    if state != "unknown" {
        clear_ready_card(db, ctx, id)?;
    } else if let Some(card) =
        crate::cards::find_by_idem(db, &ctx.agent_id, &format!("unknown:{id}"))?
    {
        crate::cards::annotate(
            db,
            &card.id,
            &[("reconciliation_evidence", json!(evidence))],
        )?;
    }
    tx.commit()?;
    crate::diag::note(
        if state == "unknown" {
            crate::diag::CLASS_REJECT
        } else {
            crate::diag::CLASS_JUDGE
        },
        state == "unknown",
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "action_reconciliation",
        state,
        started,
    );
    match output {
        Some(output) => Ok(CallOutcome::Done(output)),
        None if state == "failed" => Err(ToolError::NotExecuted(
            "receipt proves action not executed".into(),
        )),
        None => Err(ToolError::OutcomeUnknown(id.into())),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(i64::MAX)
}

pub(crate) fn capture_retry_contract(
    db: &Db,
    id: &str,
    contract: Option<crate::tools::IdempotencyContract>,
) -> Result<(), ToolError> {
    if let Some(contract) = contract.filter(|c| !c.version.is_empty() && !c.validity.is_zero()) {
        let expires =
            now_ms().saturating_add(contract.validity.as_millis().min(i64::MAX as u128) as i64);
        // INSERT OR IGNORE is deliberate: retries/restarts cannot extend a
        // provider's guarantee beyond the first attempt (D05 / ticket 11).
        db.conn().execute("INSERT OR IGNORE INTO action_retry_contracts(action_id,contract_version,stable_key,expires_at_ms) VALUES (?1,?2,?1,?3)", rusqlite::params![id,contract.version,expires])?;
    }
    Ok(())
}

pub(crate) fn authorize_idempotent_retry(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    contract: Option<crate::tools::IdempotencyContract>,
) -> Result<bool, ToolError> {
    let started = std::time::Instant::now();
    let Some(contract) = contract.filter(|c| !c.version.is_empty() && !c.validity.is_zero()) else {
        return Ok(false);
    };
    // Fail closed: a false negative needs an owner; a false positive duplicates
    // a side effect. Only the persisted, still-live exact contract is accepted.
    let tx = db.conn().unchecked_transaction()?;
    let changed = db.conn().execute("UPDATE tool_actions SET state='authorized' WHERE id=?1 AND project_id=?2 AND state='unknown' AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=?1) AND EXISTS(SELECT 1 FROM action_retry_contracts c WHERE c.action_id=?1 AND c.stable_key=?1 AND c.contract_version=?3 AND c.expires_at_ms>?4)", rusqlite::params![id,ctx.project_id,contract.version,now_ms()])?;
    if changed == 1 {
        boundary(db, ctx, id, Boundary::Granted);
        db.conn().execute(
            "UPDATE action_retry_contracts SET retry_authorized=1 WHERE action_id=?1",
            [id],
        )?;
    }
    tx.commit()?;
    crate::diag::note(
        if changed == 0 {
            crate::diag::CLASS_REJECT
        } else {
            crate::diag::CLASS_JUDGE
        },
        changed == 0,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "idempotent_retry",
        if changed == 1 {
            "live_contract"
        } else {
            "no_live_contract"
        },
        started,
    );
    Ok(changed == 1)
}

pub(crate) fn abandon(
    db: &Db,
    project: &str,
    id: &str,
    reason: &str,
    actor: &str,
) -> Result<(), ToolError> {
    let started = std::time::Instant::now();
    if reason.trim().is_empty() {
        return Err(ToolError::BadInput(
            "owner resolution requires a reason".into(),
        ));
    }
    let tx = db.conn().unchecked_transaction()?;
    let action = get(db, project, id)?;
    if action.state != "unknown" {
        return Err(ToolError::BadInput(
            "only an unknown action can be abandoned".into(),
        ));
    }
    let existing: Option<String> = db
        .conn()
        .query_row(
            "SELECT decision FROM action_resolutions WHERE action_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if existing.as_deref().is_some_and(|d| d != "abandoned") {
        return Err(ToolError::BadInput(
            "action already has a linked attempt".into(),
        ));
    }
    let changed = db.conn().execute("INSERT OR IGNORE INTO action_resolutions(action_id,decision,reason,actor) VALUES (?1,'abandoned',?2,?3)", [id,reason,actor])?;
    let ctx = ToolContext {
        project_id: project.into(),
        agent_id: action.agent_id,
        stage_run_id: action.stage_run_id,
        ..Default::default()
    };
    if changed > 0 {
        db.append_event(project, EventKind::ToolResult, json!({"action_id":id,"tool":action.tool,"state":"unknown","ok":null,"resolution":"abandoned","actor":actor,"reason":reason}), Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
        clear_ready_card(db, &ctx, id)?;
    }
    tx.commit()?;
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(project),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "action_resolution",
        "owner_abandoned",
        started,
    );
    Ok(())
}

/// Test3/13: the owner's resolution of an unknown action, if any:
/// (decision, reason, next attempt id).
pub(crate) fn resolution(
    db: &Db,
    id: &str,
) -> Result<Option<(String, String, Option<String>)>, ToolError> {
    Ok(db
        .conn()
        .query_row(
            "SELECT decision,reason,next_action_id FROM action_resolutions WHERE action_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

/// Test3/18: the action this one is the linked new attempt of, if any.
pub(crate) fn linked_origin(db: &Db, id: &str) -> Result<Option<String>, ToolError> {
    Ok(db
        .conn()
        .query_row(
            "SELECT action_id FROM action_resolutions WHERE next_action_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn has_resolution(db: &Db, id: &str) -> Result<bool, ToolError> {
    Ok(db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM action_resolutions WHERE action_id=?1)",
        [id],
        |r| r.get(0),
    )?)
}

pub(crate) fn new_owner_attempt(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    reason: &str,
    accepts_duplicate: bool,
    actor: &str,
    generation: Option<&str>,
) -> Result<Action, ToolError> {
    let started = std::time::Instant::now();
    if !accepts_duplicate || reason.trim().is_empty() {
        return Err(ToolError::BadInput(
            "new attempt requires owner reason and explicit duplicate-risk acceptance".into(),
        ));
    }
    let tx = db.conn().unchecked_transaction()?;
    let original = get(db, &ctx.project_id, id)?;
    if original.state != "unknown" || original.agent_id != ctx.agent_id {
        return Err(ToolError::BadInput(
            "original action is not unknown for this instance".into(),
        ));
    }
    let existing: Option<(String, Option<String>)> = db
        .conn()
        .query_row(
            "SELECT decision,next_action_id FROM action_resolutions WHERE action_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((decision, next)) = existing {
        if decision == "new_attempt" {
            return get(
                db,
                &ctx.project_id,
                &next.ok_or_else(|| ToolError::BadInput("missing linked attempt".into()))?,
            );
        }
        return Err(ToolError::BadInput("action already abandoned".into()));
    }
    // Reliability 11: reject other unresolved actions before linking a pending
    // attempt; linking first can make two recovery attempts block each other.
    ensure_clear_except(db, ctx, id)?;
    let next = prepare_bound(
        db,
        ctx,
        &original.tool,
        &original.input,
        Some(&format!("owner-new-attempt:{id}")),
        generation,
    )?;
    db.conn().execute("INSERT INTO action_resolutions(action_id,decision,reason,actor,next_action_id) VALUES (?1,'new_attempt',?2,?4,?3)", [id,reason,&next.id,actor])?;
    db.append_event(&ctx.project_id,EventKind::ToolResult,json!({"action_id":id,"tool":original.tool,"state":"unknown","ok":null,"resolution":"new_attempt","actor":actor,"reason":reason,"next_action_id":next.id}),Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
    // Keep the original recovery card until dispatch succeeds. A crash between
    // linking and sending leaves a durable pending attempt and an owner entry.
    tx.commit()?;
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "action_resolution",
        "owner_new_attempt",
        started,
    );
    Ok(next)
}

pub(crate) fn close_resolved_card(db: &Db, ctx: &ToolContext, id: &str) -> Result<(), ToolError> {
    clear_ready_card(db, ctx, id)
}

pub(crate) fn fail_unstarted_attempt(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    error: &ToolError,
) -> Result<(), ToolError> {
    // Reliability 11: a rejected preflight used to strand the linked pending
    // attempt forever. Only definite input/precondition rejection is terminal;
    // Evaluation 27: snapshot IO errors are also pre-dispatch failures while
    // still pending; persistence and sequencing errors retain the recovery entry. The CAS
    // must not overwrite a concurrent permission card or dispatched attempt.
    if !matches!(
        error,
        ToolError::BadInput(_)
            | ToolError::RepairableInput { .. }
            | ToolError::PathEscape(_)
            | ToolError::NotExecuted(_)
            | ToolError::Io(_)
    ) {
        return Ok(());
    }
    let started = std::time::Instant::now();
    let tx = db.conn().unchecked_transaction()?;
    let changed = db.conn().execute(
        "UPDATE tool_actions SET state='failed',error=?3 WHERE project_id=?1 AND id=?2 AND state='pending' AND question_id IS NULL",
        rusqlite::params![ctx.project_id, id, error.to_string()],
    )?;
    if changed == 1 {
        boundary(db, ctx, id, Boundary::Stopped);
        let action = get(db, &ctx.project_id, id)?;
        db.append_event(&ctx.project_id, EventKind::ToolResult,
            json!({"action_id":id,"tool":action.tool,"state":"failed","ok":false,"error":error.to_string(),"reason":"preflight_rejected"}),
            Some(&ctx.agent_id), ctx.stage_run_id.as_deref())?;
    }
    tx.commit()?;
    if changed == 1 {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "tool_preflight",
            "preflight_rejected",
            started,
        );
    }
    Ok(())
}

pub(crate) fn is_retry(db: &Db, id: &str) -> Result<bool, ToolError> {
    Ok(db.conn().query_row("SELECT EXISTS(SELECT 1 FROM action_retry_contracts WHERE action_id=?1 AND retry_authorized=1)",[id],|r|r.get(0))?)
}

/// Every actual resend rechecks the original guarantee, including after an
/// authorized-retry crash. This transition is the dispatch linearization point.
pub(crate) fn start_retry(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    contract: Option<crate::tools::IdempotencyContract>,
    permitted: bool,
) -> Result<bool, ToolError> {
    let started = std::time::Instant::now();
    let tx =
        rusqlite::Transaction::new_unchecked(db.conn(), rusqlite::TransactionBehavior::Immediate)?;
    // Test3/04 review: stopping during reconciliation forbids even a keyed
    // resend, while retaining the first attempt's unknown historical result.
    let permitted = permitted && saved_permission_admission(db, ctx).is_ok();
    let version = contract
        .filter(|c| !c.version.is_empty() && !c.validity.is_zero())
        .map(|c| c.version);
    let changed = db.conn().execute("UPDATE tool_actions SET state='executing' WHERE id=?1 AND project_id=?2 AND state='authorized' AND ?5 AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=?1) AND EXISTS(SELECT 1 FROM action_retry_contracts c WHERE c.action_id=?1 AND c.retry_authorized=1 AND c.stable_key=?1 AND c.contract_version=?3 AND c.expires_at_ms>?4)",rusqlite::params![id,ctx.project_id,version,now_ms(),permitted])?;
    if changed == 0 {
        db.conn().execute("UPDATE tool_actions SET state='unknown' WHERE id=?1 AND project_id=?2 AND state='authorized'",[id,&ctx.project_id])?;
        if !has_resolution(db, id)? {
            clear_ready_card(db, ctx, id)?;
            let tool = get(db, &ctx.project_id, id)?.tool;
            expose_unknown(
                db,
                ctx,
                id,
                &tool,
                Some("retry_contract_unavailable"),
                started,
            )?;
        }
    }
    tx.commit()?;
    crate::diag::note(
        if changed == 0 {
            crate::diag::CLASS_REJECT
        } else {
            crate::diag::CLASS_JUDGE
        },
        changed == 0,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "retry_dispatch",
        if changed == 1 {
            "live_authorized_contract"
        } else {
            "retry_no_longer_authorized"
        },
        started,
    );
    Ok(changed == 1)
}

/// D08 / reliability-19: delivery acceptance consumes stage effects. An owner
/// check/review exception cannot resolve an unknown tool outcome; the separate
/// recovery decision remains authoritative. Unrelated stage work can continue.
pub(crate) fn unresolved_delivery_actions(
    db: &Db,
    project: &str,
    run: Option<&str>,
) -> rusqlite::Result<Vec<String>> {
    let mut query = db.conn().prepare("SELECT id FROM tool_actions WHERE project_id=?1
        AND (?2 IS NULL OR stage_run_id=?2 OR stage_run_id IS NULL)
        AND (state='executing' OR (state='unknown' AND NOT EXISTS(SELECT 1 FROM action_resolutions r WHERE r.action_id=tool_actions.id))) ORDER BY id")?;
    let rows = query
        .query_map(rusqlite::params![project, run], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
