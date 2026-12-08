//! R09 / ADR 0099. The same transition builds the new receipt in the live
//! tool and checks it against confirmed history during reconstruction.
use super::*;
type ToolResult = Result<Value, ToolError>;

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Metadata {
    pub note: Option<String>,
    pub stop_reason: Option<String>,
    pub evidence: Option<Vec<String>>,
    pub version: Option<u32>,
    pub watermark: Option<i64>,
    pub recorded_dispatch_status: Option<&'static str>,
    pub observed_in_flight: Option<bool>,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::BadInput(message.into())
}

fn field(input: &Value, name: &str, cap: usize) -> Result<Option<String>, ToolError> {
    input
        .get(name)
        .map(|value| {
            let value = value
                .as_str()
                .ok_or_else(|| bad(format!("{name} requires text")))?;
            let trimmed = value.trim();
            let bounded = if name == "title" { trimmed } else { value };
            if bounded.chars().count() > cap || name == "title" && trimmed.is_empty() {
                return Err(bad(format!("invalid {name} length")));
            }
            Ok(trimmed.to_owned())
        })
        .transpose()
}

pub(super) fn evidence_ids(input: &Value) -> Result<Option<Vec<String>>, ToolError> {
    let Some(value) = input.get("evidence_action_ids") else {
        return Ok(None);
    };
    let ids = value
        .as_array()
        .filter(|ids| ids.len() <= 8)
        .ok_or_else(|| bad("evidence_action_ids requires at most eight action IDs"))?;
    let mut result = Vec::new();
    for id in ids {
        let id = id
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| bad("invalid action ID"))?;
        if !result.iter().any(|value| value == id) {
            result.push(id.to_owned());
        }
    }
    Ok(Some(result))
}

enum Change {
    None,
    Create {
        id: String,
        title: String,
    },
    Edit {
        index: usize,
        status: &'static str,
        title: String,
        meta: Metadata,
    },
    StopChild {
        index: usize,
        acknowledge: bool,
    },
}

impl Change {
    fn apply(self, tasks: &mut Vec<Task>, key: &str, watermark: Option<i64>) {
        match self {
            Self::None => {}
            Self::Create { id, title } => tasks.push(Task {
                key: key.into(),
                id,
                title,
                kind: TaskKind::Manual,
                status: "open",
                meta: Metadata {
                    version: Some(2),
                    watermark,
                    evidence: Some(vec![]),
                    recorded_dispatch_status: None,
                    observed_in_flight: None,
                    note: None,
                    stop_reason: None,
                },
                result: None,
                error: None,
                halt: Default::default(),
                handle: None,
                worker_pending: false,
                retired: false,
            }),
            Self::Edit {
                index,
                status,
                title,
                mut meta,
            } => {
                meta.version = Some(2);
                meta.watermark = watermark;
                let t = &mut tasks[index];
                t.status = status;
                t.title = title;
                t.meta = meta;
            }
            Self::StopChild { index, acknowledge } => {
                let t = &mut tasks[index];
                t.halt.store(true, Ordering::Relaxed);
                if acknowledge {
                    t.meta.watermark = watermark;
                    t.status = "stopped";
                    t.meta.observed_in_flight = t.flight_observation();
                }
            }
        }
    }
}

fn planned(
    tasks: &[Task],
    key: &str,
    input: &Value,
    create_id: impl FnOnce() -> String,
) -> Result<(Change, Value), ToolError> {
    let op = crate::tools::str_arg(input, "action")?;
    let title = field(input, "title", 240)?;
    let note = field(input, "note", 1000)?;
    let evidence = evidence_ids(input)?;
    let status = input.get("status");
    if (op != "create" && op != "update" && title.is_some())
        || (op != "update" && status.is_some())
        || (op == "create" && note.is_some())
        || (!matches!(op, "update" | "close") && evidence.is_some())
        || input.get("include_evidence").is_some()
    {
        return Err(bad("field does not apply to this action"));
    }
    if op == "create" {
        let title = title.ok_or_else(|| bad("missing title"))?;
        let id = create_id();
        return Ok((
            Change::Create {
                id: id.clone(),
                title,
            },
            json!({"task_id":id,"schema_version":2,"changed":true}),
        ));
    }
    if !matches!(op, "update" | "close" | "stop") {
        return Err(bad("unknown tasks action"));
    }
    let id = crate::tools::str_arg(input, "task_id")?;
    let Some((index, t)) = tasks
        .iter()
        .enumerate()
        .find(|(_, t)| !t.retired && t.key == key && t.id == id)
    else {
        return match op {
            "close" => Ok((Change::None, json!({"closed":false}))),
            "stop" => Ok((Change::None, json!({"stopped":false}))),
            _ => Err(bad("unknown task_id")),
        };
    };
    if t.kind == TaskKind::Subagent {
        return match op {
            "stop" if note.is_none() => {
                let acknowledge = !TaskBoard::in_flight(t)
                    && t.meta.observed_in_flight != Some(true)
                    && matches!(t.status, "failed" | "interrupted");
                let mut receipt = json!({"stopped":true,"schema_version":2,
                    "acknowledged_unfinished":acknowledge,"changed":acknowledge});
                if acknowledge {
                    // A cold host can acknowledge a lost task without observing
                    // the other process's thread exit. Persist null in that case.
                    receipt["in_flight"] = json!(t.flight_observation());
                }
                Ok((Change::StopChild { index, acknowledge }, receipt))
            }
            "close" if note.is_none() && evidence.is_none() => {
                Ok((Change::None, json!({"closed":false})))
            }
            _ => Err(bad("manual task fields cannot change a subagent")),
        };
    }
    if op == "update" && title.is_none() && status.is_none() && note.is_none() && evidence.is_none()
    {
        return Err(bad("empty update"));
    }
    let next = match op {
        "close" => "done",
        "stop" => "stopped",
        _ => match status {
            None => t.status,
            Some(v) => match v.as_str() {
                Some("open") => "open",
                Some("in_progress") => "in_progress",
                Some("blocked") => "blocked",
                _ => return Err(bad("invalid manual status")),
            },
        },
    };
    let title = title.unwrap_or_else(|| t.title.clone());
    let mut meta = t.meta.clone();
    let fresh_reason = note.as_ref().is_some_and(|n| !n.is_empty());
    if op == "stop" && t.status != "stopped" {
        // T3: omission preserves the step note, but an earlier blocker is
        // not the reason for withdrawing the outcome.
        meta.stop_reason = note.clone().filter(|reason| !reason.is_empty());
    } else if t.status == "stopped" && next == "open" {
        meta.stop_reason = None;
    }
    if let Some(note) = note {
        meta.note = (!note.is_empty()).then_some(note);
    }
    if let Some(ids) = evidence {
        meta.evidence = Some(ids);
    }
    let changed = next != t.status || title != t.title || meta != t.meta;
    if matches!(t.status, "done" | "stopped") {
        let reopen = op == "update" && next == "open" && fresh_reason;
        let repeat = matches!(op, "close" | "stop") && next == t.status && !changed;
        if !reopen && !repeat {
            return Err(bad(
                "terminal task requires an explicit reopen to open with a reason",
            ));
        }
    }
    if next == "blocked" && meta.note.is_none() {
        return Err(bad("blocked requires a note"));
    }
    if t.status == "blocked"
        && matches!(next, "open" | "in_progress")
        && (!fresh_reason || meta.note == t.meta.note)
    {
        return Err(bad("explain how the blockage was resolved"));
    }
    if next == "in_progress" {
        if let Some(other) = tasks.iter().find(|other| {
            other.key == key
                && !other.retired
                && other.kind == TaskKind::Manual
                && other.status == "in_progress"
                && other.id != id
        }) {
            return Err(bad(format!("in_progress conflict with {}", other.id)));
        }
    }
    // The original close reports false on a second close. A no-op receipt
    // leaves the confirmed watermark and the original completion fact intact.
    if op == "close" && !changed {
        return Ok((Change::None, json!({"closed":false})));
    }
    let flag = match op {
        "update" => "updated",
        "close" => "closed",
        _ => "stopped",
    };
    let output = json!({flag:true,"schema_version":2,"changed":changed});
    let change = if changed {
        Change::Edit {
            index,
            status: next,
            title,
            meta,
        }
    } else {
        Change::None
    };
    Ok((change, output))
}

pub(super) fn restore_v2(
    tasks: &mut Vec<Task>,
    input: &Value,
    output: &Value,
) -> Result<(), ToolError> {
    let watermark = input["confirmed_event_id"]
        .as_i64()
        .filter(|m| *m > 0)
        .ok_or_else(|| bad("missing confirmed task event"))?;
    if let Some(acknowledge) = output.get("acknowledged_unfinished") {
        let id = crate::tools::str_arg(input, "task_id")?;
        let task = tasks
            .iter_mut()
            .find(|t| t.id == id && t.kind == TaskKind::Subagent)
            .ok_or_else(|| bad("unknown stopped child"))?;
        let acknowledged = acknowledge
            .as_bool()
            .ok_or_else(|| bad("invalid child acknowledgement"))?;
        let mut expected = json!({"stopped":true,"schema_version":2,"acknowledged_unfinished":acknowledged,"changed":acknowledged});
        let mut flight = task.meta.observed_in_flight;
        if let Some(observed) = output.get("in_flight") {
            if !acknowledged || !(observed.is_null() || observed == false) {
                return Err(bad("invalid stopped child occupancy"));
            }
            flight = observed.as_bool();
            expected["in_flight"] = observed.clone();
        }
        if input["action"] != "stop" || output != &expected {
            return Err(bad("invalid child stop receipt"));
        }
        // R09: requesting a halt on a running worker proves neither drain
        // nor a terminal status. Restore only a confirmed acknowledgement.
        if acknowledged {
            if !matches!(task.status, "interrupted" | "failed") {
                return Err(bad("invalid acknowledged child status"));
            }
            task.status = "stopped";
            task.meta.observed_in_flight = flight;
            task.meta.watermark = Some(watermark);
        }
        return Ok(());
    }
    let id = output["task_id"].as_str().unwrap_or("");
    if input["action"] == "create" && (id.is_empty() || tasks.iter().any(|t| t.id == id)) {
        return Err(bad("invalid confirmed task id"));
    }
    let (change, expected) = planned(tasks, "", input, || id.to_owned())?;
    if expected != *output {
        return Err(bad("inconsistent confirmed task receipt"));
    }
    change.apply(tasks, "", Some(watermark));
    Ok(())
}

impl Tasks {
    pub(crate) fn execute(
        &self,
        db: &Db,
        input: &Value,
        ctx: &ToolContext,
        commit: impl FnOnce(&ToolResult) -> Result<i64, ToolError>,
    ) -> Result<ToolResult, ToolError> {
        let key = activation_key(ctx);
        if input["action"] == "list" {
            let read = (|| {
                let mut output = json!({"tasks":ctx.tasks.list(&key)});
                if input["include_evidence"] == true {
                    output["available_evidence"] = json!(super::receipts::evidence(
                        db,
                        super::receipts::Activation::from_ctx(ctx),
                        None
                    )?);
                }
                Ok(output)
            })();
            commit(&read)?;
            return Ok(read);
        }
        let started = std::time::Instant::now();
        let mut tasks = ctx.tasks.inner.lock().unwrap();
        let draft = (|| {
            if let Some(ids) = evidence_ids(input)? {
                for id in ids {
                    if super::receipts::evidence(
                        db,
                        super::receipts::Activation::from_ctx(ctx),
                        Some(&id),
                    )?
                    .is_empty()
                    {
                        return Err(bad("unconfirmed evidence action in this activation"));
                    }
                }
            }
            planned(&tasks, &key, input, || ctx.tasks.next_id())
        })();
        let (change, result) = match draft {
            Ok((change, value)) => (change, Ok(value)),
            Err(e) => (Change::None, Err(e)),
        };
        // R09: a failed SQLite commit used to leave an invisible success (or a
        // child halt) on the in-memory board. Hold the board lock until commit.
        let event = commit(&result)?;
        change.apply(&mut tasks, &key, (event > 0).then_some(event));
        drop(tasks);
        let reason = match &result {
            Err(_) => "invalid_transition_or_reference",
            Ok(v) if v["changed"] == true => "state_changed",
            Ok(_) => "no_state_change",
        };
        crate::diag::note(
            if result.is_err() {
                crate::diag::CLASS_REJECT
            } else {
                crate::diag::CLASS_JUDGE
            },
            result.is_err(),
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            Some(&key),
            ctx.action_key.as_deref(),
            "task_update",
            reason,
            started,
        );
        Ok(result)
    }
}
