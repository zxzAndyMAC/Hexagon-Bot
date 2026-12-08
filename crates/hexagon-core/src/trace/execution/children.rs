//! I06. The scheduler emits a reservation before a worker can start. The
//! worker carries that exact event across the thread boundary and references
//! it again on return. A shared role or reused task number proves no edge.
use super::index::{Relations, Scope};
use crate::db::Db;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

pub(super) fn derive(
    db: &Db,
    scope: &Scope<'_>,
    kind: &str,
    p: &Value,
    links: &mut Relations,
    facts: &mut Value,
) -> rusqlite::Result<()> {
    let now = std::time::Instant::now();
    let root = p["activation_root_turn_id"].as_i64();
    let matched = if p["kind"] == "child_dispatch" && kind == "system" {
        let call = p["parent_call"].as_i64();
        let parent = p["turn_id"].as_i64();
        let action = p["parent_action"].as_str();
        let task = p["task_id"].as_str();
        let state = p["dispatch_state"].as_str();
        let admitted = state == Some("reserved") && task.is_some_and(valid_task);
        let declined = matches!(state, Some("not_started" | "creation_failed"))
            && (p["task_id"].is_null() || task.is_some_and(valid_task));
        // A wrong root, resumed step, action or request contradicts the claim.
        // Losing a navigation edge costs inspection; guessing can credit the
        // wrong worker's return to an independently authorized dispatch.
        let valid:bool=(admitted || declined) && db.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM events c JOIN tool_actions a ON a.id=c.action_id
             JOIN events t ON t.id=c.turn_id
             WHERE c.id=?1 AND c.id<?2 AND c.kind='tool_called' AND c.action_id=?3
             AND c.project_id=?4 AND c.agent_id IS ?5 AND c.stage_run_id IS ?6
             AND c.root_turn_id=?7 AND c.turn_id=?8 AND t.root_turn_id=?7 AND t.project_id=c.project_id
             AND t.agent_id IS c.agent_id AND t.stage_run_id IS c.stage_run_id AND t.kind='turn_started'
             AND json_extract(t.execution_facts,'$.role') IN ('root','resume')
             AND json_extract(t.execution_facts,'$.gap') IS NULL
             AND a.project_id=c.project_id AND a.agent_id IS c.agent_id AND a.stage_run_id IS c.stage_run_id
             AND a.tool='subagent' AND json_extract(c.execution_facts,'$.tool')='subagent')",
            params![call,scope.before,action,scope.project,scope.agent,scope.stage,root,parent], |r|r.get(0))?;
        if valid {
            links.root = root;
            links.turn = parent;
            facts["spawn_call"] = json!(call);
            facts["spawn_action"] = json!(action);
            facts["parent_turn"] = json!(parent);
            facts["spawn_from"] = json!(call);
            facts["task"] = json!(task);
            facts["status"] = json!(state);
        }
        valid
    } else {
        let origin = &p["child_origin"];
        let reservation = origin["reservation"].as_i64();
        let binding = db.conn().query_row(
            "SELECT turn_id,json_extract(execution_facts,'$.spawn_call'),json_extract(execution_facts,'$.task'),json_extract(execution_facts,'$.spawn_action')
             FROM events WHERE id=?1 AND id<?2 AND project_id=?3 AND agent_id IS ?4 AND stage_run_id IS ?5
             AND root_turn_id=?6 AND kind='system' AND json_extract(payload,'$.kind')='child_dispatch'
             AND json_extract(execution_facts,'$.status')='reserved' AND turn_id=?7
             AND json_extract(execution_facts,'$.spawn_action')=?8 AND json_extract(execution_facts,'$.task')=?9",
            params![reservation,scope.before,scope.project,scope.agent,scope.stage,root,origin["parent_turn"].as_i64(),origin["action"].as_str(),origin["task"].as_str()],
            |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
        if let Some((parent, call, task, action)) = binding {
            let (child,closed):(Option<i64>,bool)=db.conn().query_row(
                "SELECT min(id) FILTER(WHERE kind='turn_started'),count(*) FILTER(WHERE kind='system')>0 FROM events
                 WHERE project_id=?1 AND json_extract(execution_facts,'$.dispatch')=?2 AND id<?3",
                params![scope.project,reservation,scope.before],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let is_start = kind == "turn_started";
            let state = match (is_start, child, p["dispatch_state"].as_str()) {
                (true, None, _) if links.root == root => Some("started"),
                (false, None, Some("not_started")) => Some("not_started"),
                (false, None, Some("failed" | "creation_failed")) => Some("creation_failed"),
                (false, Some(_), Some("returned")) => Some("returned"),
                (false, Some(_), Some("interrupted")) => Some("interrupted"),
                (false, Some(_), Some("failed")) => Some("failed"),
                _ => None,
            };
            if let Some(state) = state.filter(|_| !closed) {
                facts["spawn_call"] = json!(call);
                facts["dispatch"] = json!(reservation);
                facts["spawn_action"] = json!(action);
                facts["parent_turn"] = json!(parent);
                facts["task"] = json!(task);
                facts["status"] = json!(state);
                facts["spawn_from"] = if is_start {
                    json!(call)
                } else {
                    json!(child.or(reservation))
                };
                if !is_start {
                    links.root = root;
                    links.turn = Some(child.unwrap_or(parent));
                }
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if !matched {
        facts["gap"] = json!("invalid_chain");
    }
    crate::diag::note(
        if matched {
            crate::diag::CLASS_JUDGE
        } else {
            crate::diag::CLASS_REJECT
        },
        !matched,
        Some(scope.project),
        scope.agent,
        scope.stage,
        None,
        "child_dispatch",
        if matched {
            "dispatch_bound"
        } else {
            "dispatch_scope_invalid"
        },
        now,
    );
    Ok(())
}

fn valid_task(task: &str) -> bool {
    task.strip_prefix("task-")
        .and_then(|n| n.parse::<u64>().ok())
        .is_some_and(|n| n > 0 && task == format!("task-{n}"))
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ChildDispatchFact {
    #[ts(type = "number")]
    pub event: i64,
    pub task: Option<String>,
    pub state: String,
}

pub(super) fn facts(
    db: &Db,
    project: &str,
    root: i64,
    call: i64,
    water: i64,
) -> rusqlite::Result<(Vec<ChildDispatchFact>, bool, bool)> {
    let mut stmt=db.conn().prepare("SELECT id,json_extract(execution_facts,'$.task'),json_extract(execution_facts,'$.status')
        FROM events WHERE project_id=?1 AND json_extract(execution_facts,'$.spawn_call')=?2 AND root_turn_id=?3 AND id<=?4
        ORDER BY id LIMIT 33")?;
    let mut rows = stmt
        .query_map(params![project, call, root, water], |r| {
            Ok(ChildDispatchFact {
                event: r.get(0)?,
                task: r.get(1)?,
                state: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let truncated = rows.len() > 32;
    rows.truncate(32);
    let outside=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND json_extract(execution_facts,'$.spawn_call')=?2 AND root_turn_id=?3 AND id>?4)",params![project,call,root,water],|r|r.get(0))?;
    Ok((rows, truncated, outside))
}
