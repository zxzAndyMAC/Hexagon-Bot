//! Bounded runtime overview. The event watermark freezes membership and
//! terminal evidence. Ledger and card values are observed at read_at.
pub mod attempts;
pub mod children;
pub mod evidence;
pub(crate) mod index;
pub mod support;
use crate::db::Db;
pub use index::advance;
use rusqlite::{named_params, params, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExecutionFilter {
    pub agent: Option<String>,
    pub stage: Option<String>,
    pub status: Option<String>,
    pub from: Option<String>,
    pub until: Option<String>,
    pub search: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExecutionCursor {
    pub project_root: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub filter: ExecutionFilter,
    #[ts(type = "number")]
    pub watermark: i64,
    #[ts(type = "number")]
    pub before: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExecutionListRequest {
    pub filter: ExecutionFilter,
    pub cursor: Option<ExecutionCursor>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExecutionSummary {
    #[ts(type = "number")]
    pub root_turn_id: i64,
    pub agent: Option<String>,
    pub stage: Option<String>,
    pub started_at: String,
    pub status: String,
    pub gap: Option<String>,
    pub resumes: u32,
    pub children: u32,
    #[ts(type = "number | null")]
    pub known_cost_mc: Option<i64>,
    pub unknown_costs: u32,
    pub needs_review: u32,
    pub question_id: Option<String>,
    pub question_queued: Option<bool>,
    pub state_read_at: String,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ExecutionListPage {
    pub rows: Vec<ExecutionSummary>,
    pub next_cursor: Option<ExecutionCursor>,
    #[ts(type = "number")]
    pub watermark: i64,
    #[ts(type = "number")]
    pub latest_event: i64,
    pub indexing: bool,
    pub missing_spill: bool,
    pub read_at: String,
}

// All correlated lookups use the root/turn indexes. Root ordering never
// depends on the latest child, retry or terminal.
const ROOTS: &str = "WITH candidates AS (
 SELECT r.id,r.created_at,r.agent_id,r.stage_run_id,a.role,s.stage_name,json_extract(r.execution_facts,'$.gap') gap,
 (SELECT max(m.id) FROM events m INDEXED BY execution_members WHERE m.project_id=r.project_id AND m.root_turn_id=r.id AND m.kind='turn_started'
     AND m.id<=:water AND json_extract(m.execution_facts,'$.role') IN ('root','resume')) latest
 FROM events r INDEXED BY execution_roots
 LEFT JOIN agents a ON a.id=r.agent_id AND a.project_id=r.project_id
 LEFT JOIN stage_runs s ON s.id=r.stage_run_id AND s.project_id=r.project_id
 WHERE r.project_id=:project AND r.kind='turn_started' AND r.root_turn_id=r.id
 AND r.id<=:water AND r.id<:before AND r.id>:floor
 AND (:agent IS NULL OR r.agent_id=:agent) AND (:stage IS NULL OR r.stage_run_id=:stage OR s.stage_name=:stage)
 AND (:from IS NULL OR r.created_at>=:from) AND (:until IS NULL OR r.created_at<:until)
 AND (:search IS NULL OR instr(lower(coalesce(a.role,'')),lower(:search))>0 OR instr(lower(coalesce(s.stage_name,'')),lower(:search))>0
 OR r.agent_id=:search OR r.stage_run_id=:search OR EXISTS (
  SELECT 1 FROM events m INDEXED BY execution_members WHERE m.project_id=r.project_id AND m.root_turn_id=r.id AND m.id<=:water AND
   (cast(m.id as text)=:search OR m.action_id=:search OR json_extract(m.execution_facts,'$.question')=:search
    OR json_extract(m.execution_facts,'$.ledger')=:search OR json_extract(m.execution_facts,'$.reason')=:search
    OR instr(lower(coalesce(json_extract(m.execution_facts,'$.tool'),'')),lower(:search))>0)))
 ), outcomes AS (
 SELECT c.*, (SELECT e.execution_facts FROM events e INDEXED BY execution_turn WHERE e.project_id=:project AND e.turn_id=c.latest
 AND e.root_turn_id=c.id AND e.kind IN ('turn_finished','turn_failed') AND e.id<=:water ORDER BY e.id DESC LIMIT 1) terminal FROM candidates c
 ), summaries AS (
 SELECT o.*, CASE WHEN gap IN ('invalid_chain','missing_spill') THEN 'unknown'
 WHEN json_extract(terminal,'$.status')='waiting' AND json_extract(terminal,'$.question') IS NULL THEN 'unknown'
 WHEN json_extract(terminal,'$.status')='ended' AND EXISTS (
    SELECT 1 FROM events ch INDEXED BY execution_members
     WHERE ch.project_id=:project AND ch.root_turn_id=o.id AND ch.kind='turn_started' AND ch.id<=:water
       AND json_extract(ch.execution_facts,'$.role')='child' AND NOT EXISTS (
        SELECT 1 FROM events ct INDEXED BY execution_turn WHERE ct.project_id=:project AND ct.turn_id=ch.id
        AND ct.root_turn_id=o.id AND ct.kind IN ('turn_finished','turn_failed') AND ct.id<=:water
        AND json_extract(ct.execution_facts,'$.status') IN ('ended','stopped','failed'))) THEN 'unknown'
 ELSE coalesce(json_extract(terminal,'$.status'),'unknown') END status FROM outcomes o)
 SELECT id,coalesce(role,agent_id),coalesce(stage_name,stage_run_id),created_at,status,gap,
 coalesce(json_extract(terminal,'$.question'), (SELECT json_extract(m.execution_facts,'$.question')
 FROM events m INDEXED BY execution_members WHERE m.project_id=:project AND m.root_turn_id=summaries.id
 AND m.kind='system' AND m.id BETWEEN summaries.latest AND :water AND json_extract(m.execution_facts,'$.recovery')=1
 ORDER BY m.id DESC LIMIT 1)),agent_id FROM summaries
 WHERE :status IS NULL OR status=:status ORDER BY id DESC LIMIT :limit";

pub fn list(
    db: &Db,
    project: &str,
    root: &str,
    generation: u64,
    req: &ExecutionListRequest,
) -> Result<ExecutionListPage, String> {
    let tx = db
        .conn()
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let f = &req.filter;
    let limit = req.limit.unwrap_or(50).clamp(1, 100) as usize;
    let (latest, read_at): (i64, String) = tx
        .query_row(
            "SELECT coalesce(max(id),0),datetime('now') FROM events WHERE project_id=?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    let pending: Option<i64> = tx
        .query_row(
            &format!(
                "SELECT min(id) FROM events WHERE project_id=?1 AND {}",
                index::PENDING
            ),
            [project],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let covered = pending.map_or(latest, |id| id - 1);
    let (water, before) = match &req.cursor {
        None => (covered, i64::MAX),
        Some(c)
            if c.project_root == root
                && c.generation == generation
                && c.filter == *f
                && (0..=covered).contains(&c.watermark)
                && (1..=c.watermark).contains(&c.before) =>
        {
            (c.watermark, c.before)
        }
        Some(_) => {
            return Err("execution cursor does not match project, filter or watermark".into())
        }
    };
    // I03: a sparse filter must not visit every activation in one UI read.
    // The next candidate remains in the next window even when this one has
    // zero matches. Dense windows still paginate at the last returned root.
    let floor = if f == &ExecutionFilter::default() {
        None
    } else {
        tx.query_row(
            "SELECT id FROM events INDEXED BY execution_roots
            WHERE project_id=?1 AND kind='turn_started' AND root_turn_id=id
            AND id<=?2 AND id<?3 ORDER BY id DESC LIMIT 1 OFFSET 256",
            params![project, water, before],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    };
    let mut roots = tx.prepare(ROOTS).map_err(|e| e.to_string())?;
    let selected = roots.query_map(named_params! {
        ":project": project, ":water": water, ":before": before, ":floor": floor.unwrap_or(0), ":agent": f.agent,
        ":stage": f.stage, ":status": f.status, ":from": f.from, ":until": f.until,
        ":search": f.search.as_deref().filter(|v| !v.is_empty()), ":limit": limit as i64 + 1,
    }, |r| Ok((ExecutionSummary {
        root_turn_id: r.get(0)?, agent: r.get(1)?, stage: r.get(2)?, started_at: r.get(3)?,
        status: r.get(4)?, gap: r.get(5)?, question_id: r.get(6)?, question_queued: None,
        resumes: 0, children: 0, known_cost_mc: None, unknown_costs: 0, needs_review: 0,
        state_read_at: read_at.clone(),
    }, r.get::<_,Option<String>>(7)?))).map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>,_>>().map_err(|e| e.to_string())?;
    drop(roots);
    let has_more = selected.len() > limit;
    let mut rows = Vec::with_capacity(selected.len().min(limit));
    for (mut row, agent_id) in selected.into_iter().take(limit) {
        let args = params![project, row.root_turn_id, water];
        if let Some(ref q) = row.question_id {
            row.question_queued =
                crate::cards::question_queued_for_agent(db, project, agent_id.as_deref(), q)
                    .map_err(|e| e.to_string())?;
        }
        (row.resumes, row.children) = tx
            .query_row(
                "SELECT count(*) FILTER(WHERE json_extract(execution_facts,'$.role')='resume'),
                    count(*) FILTER(WHERE json_extract(execution_facts,'$.role')='child')
             FROM events INDEXED BY execution_members
             WHERE project_id=?1 AND root_turn_id=?2 AND kind='turn_started' AND id<=?3",
                args,
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        (row.known_cost_mc, row.unknown_costs) =
            attempts::activation_cost(db, project, row.root_turn_id, water)
                .map_err(|e| e.to_string())?;
        row.needs_review=tx.query_row("SELECT count(*) FROM tool_actions a INDEXED BY execution_action_request WHERE a.project_id=?1 AND a.state='unknown' AND a.request_id IN
            (SELECT e.id FROM events e INDEXED BY execution_members WHERE e.project_id=?1 AND e.root_turn_id=?2 AND e.id<=?3 AND json_extract(e.execution_facts,'$.envelope')=1)",
            args,|r|r.get(0)).map_err(|e|e.to_string())?;
        rows.push(row);
    }
    let missing_spill=tx.query_row("SELECT 1 FROM events WHERE project_id=?1 AND id<=?2 AND json_extract(execution_facts,'$.missing_payload')=1 LIMIT 1",params![project,water],|_| Ok(())).optional().map_err(|e|e.to_string())?.is_some();
    let next_before = if has_more {
        rows.last().map(|r| r.root_turn_id)
    } else {
        floor.map(|id| id + 1)
    };
    let next_cursor = next_before.map(|before| ExecutionCursor {
        project_root: root.into(),
        generation,
        filter: f.clone(),
        watermark: water,
        before,
    });
    tx.commit().map_err(|e| e.to_string())?;
    Ok(ExecutionListPage {
        rows,
        next_cursor,
        watermark: water,
        latest_event: latest,
        indexing: pending.is_some(),
        missing_spill,
        read_at,
    })
}

#[cfg(test)]
mod tests;
