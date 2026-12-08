//! Confirmed tool outcomes for the parent activation. Ledger intent, model
//! prose, and the status of the parent turn cannot establish a result.
use super::*;
use crate::actions::Action;
use rusqlite::params;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Evidence {
    action_id: String,
    tool: String,
    pub(super) confirmed_event_id: i64,
}

fn invalid() -> ToolError {
    ToolError::Exec("unverified task receipt".into())
}

/// R09: prefer omitting a reference to attributing another activation's
/// observation to this one. Use the host's validated root and request links.
/// A succeeded invocation can still report a failing check in its output.
#[derive(Clone, Copy)]
pub(crate) struct Activation<'a> {
    pub project: &'a str,
    pub agent: &'a str,
    pub stage: Option<&'a str>,
    pub root: i64,
}
impl<'a> Activation<'a> {
    pub(super) fn from_ctx(ctx: &'a ToolContext) -> Option<Self> {
        Some(Self {
            project: &ctx.project_id,
            agent: &ctx.agent_id,
            stage: ctx.stage_run_id.as_deref(),
            root: ctx.activation_root_turn_id?,
        })
    }
    pub(super) fn key(self) -> String {
        json!([self.project, self.agent, self.stage, self.root]).to_string()
    }
}

pub(super) fn evidence(
    db: &Db,
    scope: Option<Activation<'_>>,
    id: Option<&str>,
) -> Result<Vec<Evidence>, ToolError> {
    let Some(scope) = scope else {
        return Ok(vec![]);
    };
    let mut query=db.conn().prepare(
        "SELECT a.id,e.id FROM events e JOIN tool_actions a
         ON a.project_id=e.project_id AND a.agent_id=e.agent_id AND a.stage_run_id IS e.stage_run_id AND a.id=e.action_id
         JOIN events r ON r.id=a.request_id AND r.project_id=e.project_id AND r.agent_id=e.agent_id AND r.stage_run_id IS e.stage_run_id
         JOIN events t ON t.id=r.turn_id AND t.project_id=r.project_id AND t.agent_id=r.agent_id AND t.stage_run_id IS r.stage_run_id
         WHERE e.project_id=?1 AND e.agent_id=?2 AND e.stage_run_id IS ?3 AND e.root_turn_id=?4
         AND e.kind='tool_result' AND a.state='succeeded' AND a.tool NOT IN ('tasks','subagent')
         AND (?5 IS NULL OR a.id=?5) AND e.request_event_id=r.id AND r.root_turn_id=?4 AND t.root_turn_id=?4
         AND json_extract(r.execution_facts,'$.envelope')=1
         AND json_extract(t.execution_facts,'$.role') IN ('root','resume') AND json_extract(t.execution_facts,'$.gap') IS NULL
         ORDER BY e.id DESC")?;
    let rows = query.query_map(
        params![scope.project, scope.agent, scope.stage, scope.root, id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )?;
    let mut result = vec![];
    for row in rows {
        let (id, event) = row?;
        let action = crate::actions::get(db, scope.project, &id)?;
        if let Some(confirmed) = confirmed_output(db, scope, &action, action.request_id)? {
            if event == confirmed.event {
                result.push(Evidence {
                    action_id: id,
                    tool: action.tool,
                    confirmed_event_id: event,
                });
            }
        }
        if result.len() == 20 {
            break;
        }
    }
    Ok(result)
}

/// The caller has validated request membership (including the legacy parent
/// fallback). Match the actual committed outcome to its host event as well.
struct ConfirmedOutput {
    event: i64,
    value: Value,
    source: Option<Value>,
}

fn confirmed_output(
    db: &Db,
    scope: Activation<'_>,
    action: &Action,
    request_id: Option<i64>,
) -> Result<Option<ConfirmedOutput>, ToolError> {
    let project = scope.project;
    let Some(CallOutcome::Done(output)) = crate::actions::replay(action)? else {
        return Ok(None);
    };
    let mut st=db.conn().prepare("SELECT id,payload,root_turn_id,request_event_id FROM events WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3 AND kind='tool_result' AND (action_id=?4 OR json_extract(payload,'$.action_id')=?4) ORDER BY id")?;
    let rows = st.query_map(
        params![project, action.agent_id, action.stage_run_id, action.id],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        },
    )?;
    let mut confirmed = None;
    for row in rows {
        let (id, raw, index_root, request) = row?;
        let payload =
            db.hydrate_payload(project, serde_json::from_str(&raw).map_err(|_| invalid())?);
        if payload["state"] != "succeeded" {
            continue;
        }
        if confirmed.is_some()
            || request.is_some_and(|r| Some(r) != request_id)
            || index_root.is_some_and(|r| r != scope.root)
            || payload["ok"] != true
            || payload["action_id"] != action.id
            || payload["tool"] != action.tool
            || payload["result"]["tool"] != action.tool
            || payload["result"]["output"] != output
        {
            return Ok(None);
        }
        let source = if payload.get("reconciliation_evidence").is_some() {
            // The reconciliation contract proves the adapter outcome, not a
            // mutation published by the native TaskBoard.
            Some(json!("reconciliation"))
        } else {
            payload.get("task_board_source").cloned()
        };
        confirmed = Some((id, source));
    }
    Ok(confirmed.map(|(event, source)| ConfirmedOutput {
        event,
        value: output,
        source,
    }))
}

fn confirmed_operation(
    db: &Db,
    scope: Activation<'_>,
    action: &Action,
    original_request: i64,
) -> Result<Option<(Value, Value)>, ToolError> {
    let (digest, bound_source): (String, Option<String>) = db.conn().query_row(
        "SELECT input_digest,task_board_source FROM tool_actions WHERE project_id=?1 AND id=?2",
        params![scope.project, action.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if digest != format!("{:016x}", crate::tools::fnv64(&action.input.to_string())) {
        return Err(invalid());
    }
    let ConfirmedOutput {
        event,
        value: output,
        source,
    } = confirmed_output(db, scope, action, Some(original_request))?.ok_or_else(invalid)?;
    match (
        bound_source.as_deref(),
        source.as_ref().and_then(Value::as_str),
    ) {
        (Some("other"), Some("other")) => return Ok(None),
        (Some("native_tasks"), Some("native_tasks")) if action.tool == "tasks" => {}
        (Some("native_subagent"), Some("native_subagent")) if action.tool == "subagent" => {}
        (Some("legacy"), None) if source.is_none() && output.get("schema_version").is_none() => {}
        // Read-only reconciliation did not publish a native board mutation.
        (None | Some("legacy"), Some("reconciliation")) => return Ok(None),
        (Some("other"), Some("reconciliation")) => return Ok(None),
        _ => return Err(invalid()),
    }
    if output["schema_version"] == 2 {
        for id in manual::evidence_ids(&action.input)?.unwrap_or_default() {
            if !evidence(db, Some(scope), Some(&id))?
                .iter()
                .any(|e| e.confirmed_event_id < event)
            {
                return Err(invalid());
            }
        }
    }
    let mut input = action.input.clone();
    input["host_tool"] = json!(action.tool);
    input["confirmed_event_id"] = json!(event);
    Ok(Some((input, output)))
}

/// A reserved slot can be returned by a host-proven creation failure before
/// the subagent action emits a successful dispatch receipt. Never infer a
/// failed child from the action's error string or a missing terminal turn.
struct CreationFailure {
    event: i64,
    task: String,
    no_worker: bool,
}

fn allocation_failures(
    db: &Db,
    scope: Activation<'_>,
) -> Result<std::collections::HashMap<String, CreationFailure>, ToolError> {
    // The indexed reservation/outcome link is host-derived even if the parent
    // action eventually succeeded. Start from these facts: an orphaned action
    // row cannot turn a failed child into an empty, complete board.
    let mut stmt=db.conn().prepare(
        "SELECT json_extract(o.execution_facts,'$.spawn_action'),o.id,json_extract(r.execution_facts,'$.task'),
           coalesce(json_extract(o.payload,'$.code') IN ('worker_creation_failed','setup_failed','invalid_task'),0)
         FROM events o LEFT JOIN events r ON r.id=json_extract(o.execution_facts,'$.dispatch')
           AND r.kind='system' AND r.project_id=o.project_id AND r.agent_id=o.agent_id
           AND r.stage_run_id IS o.stage_run_id AND r.root_turn_id=o.root_turn_id
           AND json_extract(r.execution_facts,'$.spawn_action')=json_extract(o.execution_facts,'$.spawn_action')
           AND json_extract(r.execution_facts,'$.status')='reserved'
         WHERE o.project_id=?1 AND o.agent_id=?2 AND o.stage_run_id IS ?3 AND o.root_turn_id=?4 AND o.kind='system'
           AND json_extract(o.execution_facts,'$.dispatch') IS NOT NULL AND json_extract(o.execution_facts,'$.status')='creation_failed' ")?;
    let mut failures = std::collections::HashMap::new();
    for row in stmt.query_map(
        params![scope.project, scope.agent, scope.stage, scope.root],
        |r| {
            Ok((
                r.get(0)?,
                CreationFailure {
                    event: r.get(1)?,
                    task: r.get(2)?,
                    no_worker: r.get(3)?,
                },
            ))
        },
    )? {
        let (action, failure) = row?;
        if failures.insert(action, failure).is_some() {
            return Err(invalid());
        }
    }
    Ok(failures)
}

fn linked_attempt(
    db: &Db,
    scope: Activation<'_>,
    action: &Action,
    next: &str,
) -> Result<Action, ToolError> {
    let attempt = crate::actions::get(db, scope.project, next)?;
    let bound:bool=db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3 AND kind='tool_result'
         AND json_extract(payload,'$.action_id')=?4 AND json_extract(payload,'$.resolution')='new_attempt'
         AND json_extract(payload,'$.next_action_id')=?5)",
        params![scope.project,scope.agent,scope.stage,action.id,next],|r|r.get(0))?;
    if !bound
        || attempt.stage_run_id != action.stage_run_id
        || attempt.agent_id != action.agent_id
        || attempt.tool != action.tool
        || attempt.input != action.input
        || attempt.request_id.is_some()
    {
        return Err(invalid());
    }
    Ok(attempt)
}

/// Internal read contract for R10/R11. An error means unverified; callers must
/// discard the whole projection. No clock, worker, or side effect is replayed.
pub(crate) struct ConfirmedSnapshot {
    pub entries: Vec<Value>,
    pub confirmed_event_id: Option<i64>,
    pub uncertain_action_ids: Vec<String>,
    pub(super) key: String,
    pub(super) operations: Vec<(Value, Value)>,
}

pub(crate) fn snapshot(db: &Db, scope: Activation<'_>) -> Result<ConfirmedSnapshot, ToolError> {
    let snapshot = read_consistent(db, scope)?;
    if !snapshot.uncertain_action_ids.is_empty() {
        return Err(invalid());
    }
    Ok(snapshot)
}

/// Owner-controlled authorization/retry uses a fresh ToolContext. Recover the
/// original board from its host request before claiming this native mutation.
pub(crate) fn bind_control(
    db: &Db,
    ctx: &mut ToolContext,
    action_id: &str,
) -> Result<(), ToolError> {
    use rusqlite::OptionalExtension;
    if ctx.activation_root_turn_id.is_some() {
        return Ok(());
    }
    let mut action = crate::actions::get(db, &ctx.project_id, action_id)?;
    let mut visited = HashSet::new();
    while let Some(origin) = crate::actions::linked_origin(db, &action.id)? {
        if !visited.insert(action.id.clone()) {
            return Err(invalid());
        }
        let predecessor = crate::actions::get(db, &ctx.project_id, &origin)?;
        if predecessor.agent_id != action.agent_id
            || predecessor.stage_run_id != action.stage_run_id
            || predecessor.tool != action.tool
            || predecessor.input != action.input
        {
            return Err(invalid());
        }
        action = predecessor;
    }
    let Some(request) = action.request_id else {
        return Ok(());
    };
    let root:i64=db.conn().query_row(
        "SELECT r.root_turn_id FROM events r JOIN events t ON t.id=r.turn_id AND t.root_turn_id=r.root_turn_id
         AND t.project_id=r.project_id AND t.agent_id=r.agent_id AND t.stage_run_id IS r.stage_run_id
         WHERE r.id=?1 AND r.project_id=?2 AND r.agent_id=?3 AND r.stage_run_id IS ?4
         AND json_extract(r.execution_facts,'$.envelope')=1 AND json_extract(t.execution_facts,'$.role') IN ('root','resume')
         AND json_extract(t.execution_facts,'$.gap') IS NULL",
        params![request,ctx.project_id,ctx.agent_id,ctx.stage_run_id],|r|r.get(0)).optional()?.ok_or_else(invalid)?;
    if crate::actions::activation_superseded(db, &ctx.project_id, &ctx.agent_id, root)? {
        return Err(invalid());
    }
    let scope = Activation {
        project: &ctx.project_id,
        agent: &ctx.agent_id,
        stage: ctx.stage_run_id.as_deref(),
        root,
    };
    let frozen = for_resume(db, scope, &ctx.tasks)?;
    ctx.tasks.restore_snapshot(&scope.key(), &frozen)?;
    ctx.activation_root_turn_id = Some(root);
    Ok(())
}

pub(crate) fn for_resume(
    db: &Db,
    scope: Activation<'_>,
    live: &TaskBoard,
) -> Result<ConfirmedSnapshot, ToolError> {
    let mut snapshot = read_consistent(db, scope)?;
    snapshot.observe_workers(live);
    Ok(snapshot)
}

/// Project only worker observations from the board whose lock is held through local receipt.
pub(crate) trait WorkerObservation {
    fn observe(&self, snapshot: &mut ConfirmedSnapshot);
}
pub(crate) struct LockedBoard<'a>(std::sync::MutexGuard<'a, Vec<super::Task>>);
impl TaskBoard {
    pub(crate) fn lock_for_receiver(&self) -> Result<LockedBoard<'_>, ToolError> {
        self.inner
            .try_lock()
            .map(LockedBoard)
            .map_err(|_| ToolError::NotExecuted("task_progress_unverified".into()))
    }
}
impl WorkerObservation for TaskBoard {
    fn observe(&self, snapshot: &mut ConfirmedSnapshot) {
        snapshot.observe_workers(self);
    }
}
impl WorkerObservation for LockedBoard<'_> {
    fn observe(&self, snapshot: &mut ConfirmedSnapshot) {
        snapshot.observe_tasks(&self.0);
    }
}
impl ConfirmedSnapshot {
    /// Live worker occupancy can refine a stored dispatch, without inventing
    /// a terminal result or advancing its durable confirmation event.
    pub(crate) fn observe_workers(&mut self, board: &TaskBoard) {
        #[cfg(test)]
        if matches!(
            board.inner.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            crate::turn::outbound::fixture_checkpoint(
                crate::turn::outbound::FixturePoint::BoardQueued,
                None,
                None,
            );
        }
        self.observe_tasks(&board.inner.lock().unwrap());
    }
    fn observe_tasks(&mut self, tasks: &[super::Task]) {
        for entry in self.entries.iter_mut().filter(|e| e["kind"] == "subagent") {
            if let Some(task) = tasks.iter().find(|t| {
                t.key == self.key
                    && !t.retired
                    && t.kind == TaskKind::Subagent
                    && t.meta.recorded_dispatch_status.is_none()
                    && entry["id"] == t.id
            }) {
                // A restored placeholder has no live observation to contribute.
                entry["in_flight"] = json!(TaskBoard::in_flight(task));
                if matches!(entry["status"].as_str(), Some("running" | "interrupted")) {
                    entry["status"] = json!(task.status);
                    entry["error"] = json!(task.error);
                    entry["result"] = json!(task.result);
                }
            } else if entry["status"] == "running" {
                entry["status"] = json!("interrupted");
            }
        }
    }
}

fn read_consistent(db: &Db, scope: Activation<'_>) -> Result<ConfirmedSnapshot, ToolError> {
    let read = db
        .conn()
        .is_autocommit()
        .then(|| db.conn().unchecked_transaction())
        .transpose()?;
    let snapshot = read_snapshot(db, scope).inspect_err(|_| {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(scope.project),
            Some(scope.agent),
            scope.stage,
            Some(&scope.root.to_string()),
            "task_snapshot",
            "unverified",
            std::time::Instant::now(),
        );
    })?;
    if let Some(read) = read {
        read.commit()?;
    }
    Ok(snapshot)
}

fn read_snapshot(db: &Db, scope: Activation<'_>) -> Result<ConfirmedSnapshot, ToolError> {
    use rusqlite::OptionalExtension;
    let params = params![scope.project, scope.agent, scope.stage, scope.root];
    let root:Option<String>=db.conn().query_row(
        "SELECT payload FROM events WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3 AND id=?4 AND kind='turn_started'",params,|r|r.get(0)).optional()?;
    let root = db.hydrate_payload(
        scope.project,
        serde_json::from_str(&root.ok_or_else(invalid)?).map_err(|_| invalid())?,
    );
    if !root.is_object()
        || root.get("instruction").and_then(Value::as_str).is_none()
        || root["subagent"] == true
        || !root["resume_from_turn_id"].is_null()
        || root["activation_root_turn_id"]
            .as_i64()
            .is_some_and(|r| r != scope.root)
    {
        return Err(invalid());
    }
    // R09: select candidate requests from the exact root plus its historical
    // interval. Older envelopes lack turn_id; only an unambiguous immediately
    // preceding parent start can identify them (I2 legacy resume ruling).
    let mut query=db.conn().prepare(
        "SELECT a.id,r.id,r.payload,r.root_turn_id FROM tool_actions a JOIN events r ON r.id=a.request_id
         WHERE a.project_id=?1 AND a.agent_id=?2 AND a.stage_run_id IS ?3 AND a.tool IN ('tasks','subagent')
         AND r.project_id=a.project_id AND r.agent_id=a.agent_id AND r.stage_run_id IS a.stage_run_id
         AND r.id>?4 AND (r.root_turn_id=?4 OR json_extract(r.payload,'$.activation_root_turn_id')=?4 OR r.id<COALESCE((
           SELECT min(t.id) FROM events t WHERE t.project_id=?1 AND t.agent_id=?2 AND t.kind='turn_started' AND t.id>?4
           AND coalesce(json_extract(t.payload,'$.subagent'),0)=0 AND json_extract(t.payload,'$.resume_from_turn_id') IS NULL
         ),9223372036854775807)) ORDER BY r.id,a.rowid")?;
    let rows = query.query_map(params, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i64>>(3)?,
        ))
    })?;
    let mut failures = allocation_failures(db, scope)?;
    let mut operations = vec![];
    let mut confirmed_actions = HashSet::new();
    let mut uncertain_action_ids = vec![];
    for row in rows {
        let (id, request, raw, indexed_root) = row?;
        let envelope = db.hydrate_payload(
            scope.project,
            serde_json::from_str(&raw).map_err(|_| invalid())?,
        );
        if envelope["kind"] != "request_envelope" {
            return Err(invalid());
        }
        // A child registry cannot call tasks or subagent. A parent ledger row
        // pointing at such an envelope contradicts the registered capability.
        if envelope["subagent"] == true {
            return Err(invalid());
        }
        let turn = envelope["turn_id"].as_i64();
        let (start,raw):(i64,String)=db.conn().query_row(
            "SELECT id,payload FROM events WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3 AND kind='turn_started' AND id<?4 AND (?5 IS NULL OR id=?5) ORDER BY id DESC LIMIT 1",
            params![scope.project,scope.agent,scope.stage,request,turn],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or_else(invalid)?;
        let owner = db.hydrate_payload(
            scope.project,
            serde_json::from_str(&raw).map_err(|_| invalid())?,
        );
        let owner_root = owner["activation_root_turn_id"].as_i64().unwrap_or(start);
        if owner["subagent"] == true
            || owner_root != scope.root
            || indexed_root.is_some_and(|r| r != scope.root)
            || envelope["activation_root_turn_id"]
                .as_i64()
                .is_some_and(|r| r != scope.root)
        {
            return Err(invalid());
        }
        if start != scope.root {
            let linked:bool=db.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE id=?1 AND root_turn_id=?2 AND json_extract(execution_facts,'$.role')='resume' AND json_extract(execution_facts,'$.gap') IS NULL)",
                params![start,scope.root],|r|r.get(0))?;
            if !linked {
                return Err(invalid());
            }
        }
        let mut action = crate::actions::get(db, scope.project, &id)?;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(action.id.clone()) {
                return Err(invalid());
            }
            let failed_reservation = failures.remove(&action.id);
            let creation_proven = failed_reservation.is_some();
            if let Some(failure) = &failed_reservation {
                if action.tool != "subagent" {
                    return Err(invalid());
                }
                let mut input = action.input.clone();
                input["host_tool"] = json!("child_creation_failed");
                input["confirmed_event_id"] = json!(failure.event);
                // A background worker can fail its own initialization before
                // its thread exits. Only a pre-spawn failure proves no worker.
                operations.push((input,json!({"task_id":failure.task,"status":"failed",
                    "in_flight":failure.no_worker.then_some(false),"error":"child worker creation failed"})));
            }
            if action.state == "succeeded" {
                let operation = confirmed_operation(db, scope, &action, request)?;
                if let Some(failure) = failed_reservation {
                    if !operation.as_ref().is_some_and(|(_, o)| {
                        o["task_id"] == failure.task && o["status"] == "running"
                    }) {
                        return Err(invalid());
                    }
                }
                operations.extend(operation);
                confirmed_actions.insert(action.id);
                break;
            }
            if creation_proven && crate::actions::resolution(db, &action.id)?.is_none() {
                break;
            }
            match action.state.as_str() {
                "pending" | "authorized" | "denied" | "failed" => break,
                "unknown" => {
                    let Some((decision, _, next)) = crate::actions::resolution(db, &action.id)?
                    else {
                        return Err(invalid());
                    };
                    // An abandoned list performs no mutation. For an uncertain
                    // mutation, resume only confirmed facts and retain the
                    // owner's disposition; read-only progress stays unverified.
                    if !creation_proven
                        && !(action.tool == "tasks" && action.input["action"] == "list")
                    {
                        uncertain_action_ids.push(action.id.clone());
                    }
                    match (decision.as_str(), next) {
                        ("abandoned", None) => break,
                        ("new_attempt", Some(next)) => {
                            action = linked_attempt(db, scope, &action, &next)?;
                        }
                        _ => return Err(invalid()),
                    }
                }
                _ => return Err(invalid()),
            }
        }
    }
    if !failures.is_empty() {
        return Err(invalid());
    }
    // Reading only ledger rows silently drops an outcome if its row or request
    // link was damaged. Cross-check the indexed host results before publishing.
    let mut outcomes=db.conn().prepare("SELECT action_id,payload FROM events WHERE project_id=?1 AND agent_id=?2 AND stage_run_id IS ?3 AND root_turn_id=?4 AND kind='tool_result' AND (json_extract(payload,'$.tool') IN ('tasks','subagent') OR json_extract(payload,'$.spilled') IS NOT NULL)")?;
    for row in outcomes.query_map(params, |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
    })? {
        let (id, raw) = row?;
        let payload = db.hydrate_payload(
            scope.project,
            serde_json::from_str(&raw).map_err(|_| invalid())?,
        );
        if matches!(payload["tool"].as_str(), Some("tasks" | "subagent"))
            && payload["state"] == "succeeded"
            && !id.as_ref().is_some_and(|id| confirmed_actions.contains(id))
        {
            return Err(invalid());
        }
    }
    operations.sort_by_key(|(input, _)| input["confirmed_event_id"].as_i64());
    let key = scope.key();
    let entries: Vec<_> = TaskBoard::restored_tasks(&operations)?
        .into_iter()
        .map(|task| {
            let flight = if task.kind == TaskKind::Manual {
                Some(false)
            } else {
                task.meta.observed_in_flight
            };
            let mut entry = task.entry(flight);
            if task.kind == TaskKind::Subagent
                && task.status == "interrupted"
                && task.meta.recorded_dispatch_status == Some("running")
                && flight.is_none()
            {
                // The DB records dispatch acceptance. Only a live board can
                // distinguish an active worker from a host that has reopened.
                entry["status"] = json!("running");
                entry["error"] = json!("child return and drain unconfirmed");
            }
            entry
        })
        .collect();
    let confirmed_event_id = entries
        .iter()
        .filter_map(|entry| entry["updated_event_id"].as_i64())
        .max();
    Ok(ConfirmedSnapshot {
        uncertain_action_ids,
        key,
        entries,
        confirmed_event_id,
        operations,
    })
}
