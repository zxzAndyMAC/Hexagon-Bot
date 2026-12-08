//! I05: project-scoped projections over the existing per-send usage ledger.
use crate::db::Db;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum AttemptScope {
    Event {
        #[ts(type = "number")]
        event: i64,
    },
    Activation {
        #[ts(type = "number")]
        root: i64,
        #[ts(type = "number")]
        water: i64,
    },
    Detached,
    ImageGaps,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct AttemptCursor {
    pub project_id: String,
    pub project_root: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub scope: AttemptScope,
    #[ts(type = "number")]
    pub through: i64,
    #[ts(type = "number")]
    pub after: i64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct AttemptQuery {
    pub scope: AttemptScope,
    pub cursor: Option<AttemptCursor>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct RequestAttempt {
    #[ts(type = "number | null")]
    pub turn_id: Option<i64>,
    #[ts(type = "number | null")]
    pub root_turn_id: Option<i64>,
    pub timing: Option<crate::request_timing::RequestTiming>,
    #[ts(type = "number | null")]
    pub live_elapsed_ms: Option<i64>,
    pub following_wait: Option<crate::request_timing::RequestWait>,
    pub request: String,
    pub state: Option<String>,
    pub purpose: Option<String>,
    pub slot: Option<String>,
    pub configured_model: Option<String>,
    pub observed_model: Option<String>,
    pub error_code: Option<String>,
    pub http_status: Option<u16>,
    pub origin_kind: Option<String>,
    pub origin_ref: Option<String>,
    #[ts(type = "number | null")]
    pub origin_event: Option<i64>,
    #[ts(type = "number | null")]
    pub input_tokens: Option<i64>,
    #[ts(type = "number | null")]
    pub output_tokens: Option<i64>,
    #[ts(type = "number")]
    pub booked_mc: i64,
    pub cost_known: bool,
    #[ts(type = "number | null")]
    pub input_per_1k_mc: Option<i64>,
    #[ts(type = "number | null")]
    pub output_per_1k_mc: Option<i64>,
}

#[derive(Debug, Serialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct AttemptPage {
    /// The standalone ledger can be empty while an actual image is settling.
    /// Its open panel follows that reservation even with the missing-receipts disclosure closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub awaiting_image_receipt: Option<bool>,
    pub attempts: Vec<RequestAttempt>,
    #[ts(type = "number[]")]
    pub missing_image_events: Vec<i64>,
    pub next: Option<AttemptCursor>,
    pub read_at: String,
}

// I04/I05: a legacy checkpoint is a witness for its exact ledger ID only.
// An ambiguous activation is left out of all activation totals. New direct
// evidence takes precedence over later mutable recovery records.
const LEGACY_CHECKPOINT: &str = "SELECT min(e.id) FROM events e INDEXED BY execution_ledger WHERE e.project_id=u.project_id
 AND json_extract(e.execution_facts,'$.ledger') IS NOT NULL
 AND json_extract(e.execution_facts,'$.ledger')=u.request_id
 AND e.agent_id IS u.agent_id AND e.stage_run_id IS u.stage_run_id AND e.root_turn_id IS NOT NULL
 HAVING count(DISTINCT e.root_turn_id)=1 AND NOT EXISTS(SELECT 1 FROM events x INDEXED BY execution_ledger
 WHERE x.project_id=u.project_id AND json_extract(x.execution_facts,'$.ledger') IS NOT NULL AND json_extract(x.execution_facts,'$.ledger')=u.request_id
 AND x.root_turn_id IS NOT NULL AND (x.agent_id IS NOT u.agent_id OR x.stage_run_id IS NOT u.stage_run_id))";

/// Both node detail and the expandable graph must use the same witness. A
/// same-agent checkpoint can still refer to a different activation (I05 review).
pub(super) fn checkpoint_attempt(
    db: &Db,
    project: &str,
    checkpoint: i64,
    ledger: &str,
) -> rusqlite::Result<Option<i64>> {
    let sql = format!(
        "SELECT u.id FROM events c JOIN usage u ON u.project_id=c.project_id
        AND u.request_id=json_extract(c.execution_facts,'$.ledger') AND u.record_kind='request'
        AND u.agent_id IS c.agent_id AND u.stage_run_id IS c.stage_run_id
        WHERE c.id=?1 AND c.project_id=?2 AND u.request_id=?3
          AND c.root_turn_id=CASE WHEN u.origin_kind IS NULL
            THEN (SELECT root_turn_id FROM events WHERE id=({LEGACY_CHECKPOINT}))
            ELSE u.origin_root END"
    );
    db.conn()
        .query_row(&sql, params![checkpoint, project, ledger], |r| r.get(0))
        .optional()
}

pub(super) fn activation_cost(
    db: &Db,
    project: &str,
    root: i64,
    water: i64,
) -> rusqlite::Result<(Option<i64>, u32)> {
    // I05 review: seek the stamped receipts and sparse checkpoints. A run
    // with one request can contain tens of thousands of unrelated tool events.
    let sql = format!("WITH checkpoints AS MATERIALIZED (
        SELECT DISTINCT json_extract(execution_facts,'$.ledger') ledger FROM events INDEXED BY checkpoint_activation
        WHERE project_id=?1 AND root_turn_id=?2 AND id<=?3 AND json_extract(execution_facts,'$.ledger') IS NOT NULL),
        linked(id) AS (
            SELECT u.id FROM usage u WHERE u.project_id=?1 AND u.record_kind='request' AND u.origin_root=?2 AND u.origin_event_id<=?3
            UNION
            SELECT u.id FROM checkpoints c JOIN usage u ON u.project_id=?1 AND u.request_id=c.ledger
            JOIN events e ON e.id=({LEGACY_CHECKPOINT})
            WHERE u.record_kind='request' AND u.origin_kind IS NULL AND e.root_turn_id=?2 AND e.id<=?3)
        SELECT sum(u.cost_millicents) FILTER(WHERE u.cost_known=1 OR u.cost_millicents!=0 OR u.request_state='not_sent'),
               count(*) FILTER(WHERE u.cost_known=0 AND coalesce(u.request_state,'')!='not_sent')
               + (SELECT count(*) FROM checkpoints c WHERE NOT EXISTS(SELECT 1 FROM usage b WHERE b.project_id=?1 AND b.record_kind='request' AND b.request_id=c.ledger))
        FROM linked JOIN usage u ON u.id=linked.id");
    db.conn()
        .query_row(&sql, params![project, root, water], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
}

// Provider-controlled model names are identifiers, never URLs, prompt text,
// headers or serialized response bodies in the diagnostics surface.
fn display_id(raw: Option<String>) -> Option<String> {
    raw.filter(|v| {
        !v.is_empty()
            && v.len() <= 256
            && v.chars()
                .all(|c| c.is_alphanumeric() || "-._:/".contains(c))
            && !v.contains("://")
            && !crate::release_secret::suspected(v)
    })
}

// An image run can outlive its post-return accounting. Project it only at
// its explicit intent or in the existing missing-receipt view. No token,
// price or charge is inferred from timing evidence.
fn unbooked_image(db: &Db, project: &str, event: i64) -> rusqlite::Result<Option<RequestAttempt>> {
    db.conn().query_row(
        "SELECT d.request_id,d.model,d.proposal,d.timing_key,d.request_timing
         FROM image_dispatches d JOIN events e ON e.id=d.event AND e.project_id=d.project_id
         WHERE d.project_id=?1 AND d.event=?2 AND json_extract(e.execution_facts,'$.image_request')=1",
        params![project,event], |r| {
            let key: Option<String> = r.get(3)?;
            let active = key.as_deref().and_then(|k| crate::request_timing::live(db,k));
            let elapsed = active.as_ref().map(|(_,ms)| *ms);
            let stored = r.get::<_,Option<String>>(4)?.and_then(|s| serde_json::from_str(&s).ok());
            // I08: a reader may hold a pre-booking SQLite snapshot while
            // the live guard has just settled. Recovery clears this marker.
            let state = if key.is_some() { "pending" } else { "outcome_unknown" };
            Ok(RequestAttempt {
                request: r.get(0)?, state: Some(state.into()), purpose: Some(crate::usage::ARTIST_PURPOSE.into()),
                slot: Some(crate::provider_config::IMAGE_SLOT.into()), configured_model: display_id(r.get(1)?),
                origin_ref: display_id(r.get(2)?), origin_event: Some(event), origin_kind: Some("artist_image_request".into()),
                turn_id: None, root_turn_id: None, observed_model: None, error_code: None, http_status: None,
                input_tokens: None, output_tokens: None, booked_mc: 0, cost_known: false,
                input_per_1k_mc: None, output_per_1k_mc: None,
                timing: active.map(|(t,_)| t).or(stored), live_elapsed_ms: elapsed, following_wait: None,
            })
        }
    ).optional()
}

pub fn list(
    db: &Db,
    project: &str,
    path: &str,
    generation: u64,
    query: &AttemptQuery,
) -> Result<AttemptPage, String> {
    let read = || -> rusqlite::Result<AttemptPage> {
        let tx = db.conn().unchecked_transaction()?;
        let read_at = tx.query_row("SELECT datetime('now')", [], |r| r.get(0))?;
        let gaps = query.scope == AttemptScope::ImageGaps;
        let latest:i64=tx.query_row(if gaps {
            "SELECT coalesce(max(id),0) FROM events WHERE project_id=?1 AND json_extract(execution_facts,'$.image_request')=1"
        } else {"SELECT coalesce(max(id),0) FROM usage WHERE project_id=?1 AND record_kind='request'"},[project],|r|r.get(0))?;
        let (after, through) = match &query.cursor {
            None => (0, latest),
            Some(c)
                if c.project_id == project
                    && c.project_root == path
                    && c.generation == generation
                    && c.scope == query.scope
                    && (0..=c.through).contains(&c.after)
                    && c.through <= latest =>
            {
                (c.after, c.through)
            }
            Some(_) => return Err(rusqlite::Error::InvalidQuery),
        };
        let limit = i64::from(query.limit.unwrap_or(40).clamp(1, 100));
        // Seek a bounded candidate page even if every row is associated or
        // every image has a receipt. An empty page may still have a cursor.
        let (candidate, event) = match query.scope {
            AttemptScope::Activation { root, water } => {
                let sql=format!("WITH witnesses AS MATERIALIZED (SELECT DISTINCT json_extract(execution_facts,'$.ledger') ledger FROM events INDEXED BY checkpoint_activation WHERE project_id=?1 AND root_turn_id=?2 AND id<=?3 AND json_extract(execution_facts,'$.ledger') IS NOT NULL)
                    SELECT id FROM usage WHERE project_id=?1 AND origin_root=?2 AND origin_event_id<=?3 AND record_kind='request' AND id>?4 AND id<=?5
                    UNION ALL SELECT u.id FROM witnesses w JOIN usage u ON u.project_id=?1 AND u.request_id=w.ledger
                    JOIN events e ON e.id=({LEGACY_CHECKPOINT}) WHERE u.origin_kind IS NULL AND u.record_kind='request' AND u.id>?4 AND u.id<=?5 AND e.root_turn_id=?2 AND e.id<=?3 ORDER BY id LIMIT ?6");
                let mut stmt = tx.prepare(&sql)?;
                let ids = stmt
                    .query_map(
                        params![project, root, water, after, through, limit + 1],
                        |r| r.get(0),
                    )?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                (ids, Some(root))
            }
            AttemptScope::Event { event } => {
                let (checkpoint,attempt):(Option<String>, Option<String>)=tx.query_row("SELECT json_extract(execution_facts,'$.ledger'),json_extract(execution_facts,'$.attempt_id') FROM events WHERE project_id=?1 AND id=?2",params![project,event],|r|Ok((r.get(0)?,r.get(1)?)))?;
                let checkpoint = match checkpoint {
                    Some(ledger) => checkpoint_attempt(db, project, event, &ledger)?,
                    None => None,
                };
                let sql="SELECT id FROM usage WHERE project_id=?1 AND record_kind='request' AND id>?2 AND id<=?3 AND origin_event_id=?5
                  UNION SELECT id FROM usage WHERE project_id=?1 AND record_kind='request' AND id>?2 AND id<=?3 AND id=?6
                  UNION SELECT id FROM usage WHERE project_id=?1 AND record_kind='request' AND id>?2 AND id<=?3 AND request_id=?7
                  ORDER BY id LIMIT ?4";
                let mut stmt = tx.prepare(sql)?;
                let ids = stmt
                    .query_map(
                        params![
                            project,
                            after,
                            through,
                            limit + 1,
                            event,
                            checkpoint,
                            attempt
                        ],
                        |r| r.get(0),
                    )?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                (ids, Some(event))
            }
            _ => {
                let sql = if gaps {
                    "SELECT id FROM events WHERE project_id=?1 AND json_extract(execution_facts,'$.image_request')=1 AND id>?2 AND id<=?3 ORDER BY id LIMIT ?4"
                } else {
                    "SELECT id FROM usage WHERE project_id=?1 AND record_kind='request' AND id>?2 AND id<=?3 ORDER BY id LIMIT ?4"
                };
                let mut stmt = tx.prepare(sql)?;
                let ids = stmt
                    .query_map(params![project, after, through, limit + 1], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                (ids, None)
            }
        };
        let awaiting_image_receipt = if query.scope == AttemptScope::Detached {
            let pending: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM image_dispatches WHERE project_id=?1 AND timing_key IS NOT NULL)",
                [project], |r| r.get(0),
            )?;
            pending.then_some(true)
        } else {
            None
        };
        let mut page = AttemptPage {
            awaiting_image_receipt,
            attempts: vec![],
            missing_image_events: vec![],
            read_at,
            next: None,
        };
        if candidate.len() > limit as usize {
            page.next = Some(AttemptCursor {
                project_id: project.into(),
                project_root: path.into(),
                generation,
                scope: query.scope.clone(),
                through,
                after: candidate[limit as usize - 1],
            });
        }
        let sql=format!("SELECT u.request_id,u.request_state,u.purpose,u.model,u.actual_model,u.observed_model,u.error_code,u.http_status,
          coalesce(u.origin_kind,CASE WHEN e.id IS NOT NULL THEN 'checkpoint' END),CASE WHEN u.origin_kind!='request_envelope' THEN u.origin_ref END,e.id,
          CASE WHEN u.prompt_known THEN u.prompt_tokens END,CASE WHEN u.completion_known THEN u.completion_tokens END,
          u.cost_millicents,u.cost_known,CASE WHEN json_valid(u.price_basis) THEN json_extract(u.price_basis,'$.prompt_per_1k_mc') END,
          CASE WHEN json_valid(u.price_basis) THEN json_extract(u.price_basis,'$.completion_per_1k_mc') END, u.request_timing, CASE WHEN u.request_state='pending' THEN u.timing_key END, w.after_request,w.kind,w.started_ms,w.ended_ms,w.elapsed_ms,w.reason,w.next_candidate,w.live_key,e.turn_id,e.root_turn_id, successor.request_timing IS NOT NULL,successor.timing_key, json_extract(successor.request_timing,'$.started_ms')
          FROM usage u LEFT JOIN request_waits w ON w.project_id=u.project_id AND w.after_request=u.request_id LEFT JOIN usage successor ON successor.project_id=w.project_id AND successor.request_id=w.next_candidate LEFT JOIN events e ON e.project_id=u.project_id AND e.id=CASE WHEN u.origin_kind IS NULL THEN ({LEGACY_CHECKPOINT}) ELSE u.origin_event_id END
          WHERE u.project_id=?1 AND u.id=?2 AND (?3 OR (CASE WHEN u.origin_kind IS NULL THEN e.root_turn_id ELSE u.origin_root END) IS NULL)");
        let mut stmt = tx.prepare(&sql)?;
        for id in candidate.into_iter().take(limit as usize) {
            if gaps {
                if !tx.query_row("SELECT EXISTS(SELECT 1 FROM usage WHERE project_id=?1 AND record_kind='request' AND origin_event_id=?2)",params![project,id],|r|r.get::<_,bool>(0))? {
                    page.missing_image_events.push(id);
                    if let Some(image)=unbooked_image(db,project,id)? {page.attempts.push(image);}
                }
            } else if let Some(row) = stmt
                .query_row(params![project, id, event.is_some()], |r| {
                    let active = r
                        .get::<_, Option<String>>(18)?
                        .and_then(|k| crate::request_timing::live(db, &k));
                    let stored = r
                        .get::<_, Option<String>>(17)?
                        .and_then(|s| serde_json::from_str(&s).ok());
                    let following_wait = if let Some(after_request) = r.get(19)? {
                        let live_next = r
                            .get::<_, Option<String>>(30)?
                            .and_then(|k| crate::request_timing::live(db, &k));
                        let proven = r.get::<_, bool>(29)? || live_next.is_some();
                        Some(crate::request_timing::RequestWait {
                            after_request,
                            before_request: if proven { r.get(25)? } else { None },
                            next_started_ms: live_next.map(|(t, _)| t.started_ms).or(r.get(31)?),
                            live_elapsed_ms: r
                                .get::<_, Option<String>>(26)?
                                .and_then(|k| crate::request_timing::live_wait(db, &k)),
                            kind: r.get(20)?,
                            started_ms: r.get(21)?,
                            ended_ms: r.get(22)?,
                            elapsed_ms: r.get(23)?,
                            reason: r.get(24)?,
                        })
                    } else {
                        None
                    };
                    Ok(RequestAttempt {
                        turn_id: r.get(27)?,
                        root_turn_id: r.get(28)?,
                        live_elapsed_ms: active.as_ref().map(|(_, ms)| *ms),
                        timing: active.map(|(t, _)| t).or(stored),
                        following_wait,
                        request: r.get(0)?,
                        state: r.get(1)?,
                        purpose: display_id(r.get(2)?),
                        slot: display_id(r.get(3)?),
                        configured_model: display_id(r.get(4)?),
                        observed_model: display_id(r.get(5)?),
                        error_code: display_id(r.get(6)?),
                        http_status: r.get(7)?,
                        origin_kind: r.get(8)?,
                        origin_ref: display_id(r.get(9)?),
                        origin_event: r.get(10)?,
                        input_tokens: r.get(11)?,
                        output_tokens: r.get(12)?,
                        booked_mc: r.get(13)?,
                        cost_known: r.get(14)?,
                        input_per_1k_mc: r.get(15)?,
                        output_per_1k_mc: r.get(16)?,
                    })
                })
                .optional()?
            {
                page.attempts.push(row);
            }
        }
        if let AttemptScope::Event { event } = query.scope {
            if after == 0 && page.attempts.is_empty() {
                if let Some(image) = unbooked_image(db, project, event)? {
                    page.attempts.push(image);
                }
            }
        }
        drop(stmt);
        tx.commit()?;
        Ok(page)
    };
    read().map_err(|e| e.to_string())
}
