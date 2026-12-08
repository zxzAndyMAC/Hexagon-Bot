//! R10/R11 (ADR 0099). Only a complete R09 projection may supply counts.
//! Unknown costs one manual check; treating missing facts as completion can lose work.
use super::receipts::{self, Activation};
use crate::db::Db;
use crate::tools::ToolError;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct TaskProgressRequest {
    pub expected_project_root: String,
    pub agent_id: String,
    #[ts(type = "number")]
    pub activation_root_turn_id: i64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct TaskProgressEvidence {
    pub action_id: String,
    #[ts(type = "number")]
    pub event_id: i64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct TaskProgressEntry {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub note: Option<String>,
    pub stop_reason: Option<String>,
    pub in_flight: Option<bool>,
    #[ts(type = "number | null")]
    pub updated_event_id: Option<i64>,
    /// Legacy receipts have no reference field. Never return the tool payload.
    pub evidence: Option<Vec<TaskProgressEvidence>>,
}

#[derive(Debug, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct TaskProgressCounts {
    pub open: u32,
    pub in_progress: u32,
    pub blocked: u32,
    pub done: u32,
    pub stopped: u32,
    pub children: u32,
    pub child_unfinished: u32,
}
impl TaskProgressCounts {
    pub(crate) fn remaining(&self) -> bool {
        self.open > 0 || self.in_progress > 0 || self.blocked > 0 || self.child_unfinished > 0
    }
}
#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum TaskProgressAvailability {
    Ready,
    Unverified,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct TaskProgressSnapshot {
    pub project_root: String,
    pub agent_id: String,
    #[ts(type = "number")]
    pub activation_root_turn_id: i64,
    pub availability: TaskProgressAvailability,
    pub project_paused: Option<bool>,
    #[ts(type = "number | null")]
    pub confirmed_event_id: Option<i64>,
    pub counts: Option<TaskProgressCounts>,
    pub entries: Vec<TaskProgressEntry>,
}

pub(crate) fn read(
    db: &Db,
    project: &str,
    req: &TaskProgressRequest,
    live: Option<&dyn receipts::WorkerObservation>,
) -> Result<TaskProgressSnapshot, ToolError> {
    let tx = db
        .conn()
        .is_autocommit()
        .then(|| db.conn().unchecked_transaction())
        .transpose()?;
    let mut out = TaskProgressSnapshot {
        project_root: req.expected_project_root.clone(),
        agent_id: req.agent_id.clone(),
        activation_root_turn_id: req.activation_root_turn_id,
        availability: TaskProgressAvailability::Unverified,
        project_paused: None,
        confirmed_event_id: None,
        counts: None,
        entries: vec![],
    };
    let stage:Option<Option<String>>=db.conn().query_row("SELECT stage_run_id FROM events WHERE project_id=?1 AND agent_id=?2 AND id=?3 AND kind='turn_started'",
        params![project,req.agent_id,req.activation_root_turn_id],|r|r.get(0)).optional()?;
    if let Some(stage) = stage {
        out.project_paused = crate::orchestra::is_paused(db, project).ok();
        let scope = Activation {
            project,
            agent: &req.agent_id,
            stage: stage.as_deref(),
            root: req.activation_root_turn_id,
        };
        if let Ok((entries, counts, water)) = project_entries(db, scope, live) {
            out.availability = TaskProgressAvailability::Ready;
            out.entries = entries;
            out.counts = Some(counts);
            out.confirmed_event_id = water;
        }
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(out)
}

fn project_entries(
    db: &Db,
    scope: Activation<'_>,
    live: Option<&dyn receipts::WorkerObservation>,
) -> Result<(Vec<TaskProgressEntry>, TaskProgressCounts, Option<i64>), ToolError> {
    let mut frozen = receipts::snapshot(db, scope)?;
    if let Some(board) = live {
        board.observe(&mut frozen);
    }
    let mut entries = vec![];
    let mut counts = TaskProgressCounts::default();
    let invalid = || ToolError::Exec("invalid confirmed task progress".into());
    for value in frozen.entries {
        let mut entry: TaskProgressEntry =
            serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        match (entry.kind.as_str(), entry.status.as_str()) {
            ("manual", "open") => counts.open += 1,
            ("manual", "in_progress") => counts.in_progress += 1,
            ("manual", "blocked") => counts.blocked += 1,
            ("manual", "done") => counts.done += 1,
            ("manual", "stopped") => counts.stopped += 1,
            ("subagent", "running" | "interrupted" | "failed" | "done" | "stopped") => {
                counts.children += 1;
                if !matches!(entry.status.as_str(), "done" | "stopped")
                    || entry.in_flight != Some(false)
                {
                    counts.child_unfinished += 1;
                }
            }
            _ => return Err(invalid()),
        }
        if let Some(ids) = value["evidence_action_ids"].as_array() {
            let mut refs = vec![];
            for id in ids {
                let id = id.as_str().ok_or_else(invalid)?;
                let reference = receipts::evidence(db, Some(scope), Some(id))?
                    .into_iter()
                    .next()
                    .ok_or_else(invalid)?;
                refs.push(TaskProgressEvidence {
                    action_id: id.to_owned(),
                    event_id: reference.confirmed_event_id,
                });
            }
            entry.evidence = Some(refs);
        }
        entries.push(entry);
    }
    Ok((entries, counts, frozen.confirmed_event_id))
}
