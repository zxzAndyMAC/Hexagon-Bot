//! I04 projects event instances and proved references from the I03 index.
//! The event page is frozen at a watermark. Mutable action/card evidence is
//! fetched only on selection, with its own read timestamp.
use crate::db::Db;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceCursor {
    pub project_root: String,
    #[ts(type = "number")]
    pub generation: u64,
    #[ts(type = "number")]
    pub root: i64,
    #[ts(type = "number")]
    pub water: i64,
    #[ts(type = "number")]
    pub after: i64,
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceQuery {
    /// An overview root or a specific timeline event.
    #[ts(type = "number")]
    pub event: i64,
    #[ts(type = "number | null")]
    pub water: Option<i64>,
    pub cursor: Option<EvidenceCursor>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceNode {
    #[ts(type = "number")]
    pub id: i64,
    #[ts(type = "number")]
    pub turn: i64,
    pub kind: String,
    pub at: String,
    pub tool: Option<String>,
    pub action: Option<String>,
    pub status: Option<String>,
    pub gap: Option<String>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceEdge {
    #[ts(type = "number")]
    pub from: i64,
    #[ts(type = "number")]
    pub to: i64,
    pub relation: String,
    /// Identity of the recorded field(s) proving this edge.
    pub source: String,
    pub from_at: String,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidencePage {
    #[ts(type = "number")]
    pub root: i64,
    pub started_at: String,
    #[ts(type = "number")]
    pub water: i64,
    pub nodes: Vec<EvidenceNode>,
    pub edges: Vec<EvidenceEdge>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub partial_actions: Vec<String>,
    pub action_timings:
        std::collections::BTreeMap<String, Vec<crate::action_timing::ActionInterval>>,
    #[ts(type = "number[]")]
    pub boundary: Vec<i64>,
    pub partial: Option<String>,
    pub earlier: bool,
    pub next: Option<EvidenceCursor>,
}

fn covered(db: &Db, project: &str) -> rusqlite::Result<i64> {
    db.conn().query_row(&format!("SELECT coalesce((SELECT min(id)-1 FROM events WHERE project_id=?1 AND {}),(SELECT max(id) FROM events WHERE project_id=?1),0)",super::index::PENDING),[project],|r|r.get(0))
}

struct Member {
    node: EvidenceNode,
    request: Option<i64>,
    parent: Option<i64>,
    card: Option<String>,
    spawn_from: Option<i64>,
    spawn_action: Option<String>,
    task: Option<String>,
}

// The page never selects a full payload (including a small inline checkpoint).
const MEMBERS: &str = "SELECT id,turn_id, CASE WHEN kind='turn_started' THEN coalesce(json_extract(execution_facts,'$.role'),kind)
 WHEN kind='system' THEN coalesce(json_extract(payload,'$.kind'),kind) ELSE kind END,
 created_at,json_extract(execution_facts,'$.tool'),action_id,
 coalesce(json_extract(execution_facts,'$.status'),CASE WHEN kind='tool_result' THEN json_extract(payload,'$.state') END),
 CASE WHEN action_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM tool_actions a WHERE a.id=events.action_id AND a.project_id=events.project_id AND a.agent_id IS events.agent_id AND a.stage_run_id IS events.stage_run_id) THEN 'missing_action'
 WHEN json_extract(execution_facts,'$.role')='child' AND json_extract(execution_facts,'$.spawn_call') IS NULL THEN coalesce(json_extract(execution_facts,'$.gap'),'missing_dispatch')
 WHEN json_extract(execution_facts,'$.reason')='interrupted_shutdown' OR json_extract(payload,'$.discovery')=1 THEN 'discovery'
 WHEN json_extract(execution_facts,'$.missing_payload')=1 THEN 'missing_spill' ELSE json_extract(execution_facts,'$.gap') END,
 request_event_id,coalesce(json_extract(execution_facts,'$.parent'),json_extract(execution_facts,'$.checkpoint')),
 CASE WHEN json_extract(execution_facts,'$.permission_via_card')=1 THEN json_extract(execution_facts,'$.question') END,
 json_extract(execution_facts,'$.spawn_from'),json_extract(execution_facts,'$.spawn_action'),json_extract(execution_facts,'$.task')
 FROM events WHERE project_id=?1 AND root_turn_id=?2 AND id>?3 AND id<=?4 ORDER BY id LIMIT ?5";

fn edge(db: &Db, project: &str, root: i64, m: &Member) -> rusqlite::Result<Option<EvidenceEdge>> {
    let n = &m.node;
    if n.action.is_some() && n.gap.as_deref() == Some("missing_action") {
        return Ok(None);
    }
    // I04: only an unambiguous original invocation can anchor its action
    // outcomes. A missing/duplicate call costs a visible gap; guessing can
    // falsely credit another invocation's success to an unknown side effect.
    let call = if n.action.is_some() && n.kind != "tool_called" {
        db.conn().query_row("SELECT CASE WHEN count(*)=1 THEN min(id) END FROM
         (SELECT id FROM events WHERE project_id=?1 AND root_turn_id=?2 AND action_id=?3 AND kind='tool_called' AND id<?4 LIMIT 2)",
            params![project,root,n.action,n.id],|r|r.get::<_,Option<i64>>(0))?
    } else {
        None
    };
    let (from, relation, source) = if let Some(from)=m.spawn_from {
        let relation = match n.kind.as_str() {
            "child" => "spawn",
            "child_dispatch_outcome" => "dispatch_receipt",
            _ => "dispatch",
        };
        (from,relation,[m.spawn_action.as_deref(), m.task.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" · "))
    } else if let Some(call) = call {
        (
            call,
            "action",
            action_proof(m),
        )
    } else if let Some((origin,id))=match &n.action {
        Some(a)=>db.conn().query_row("SELECT r.action_id,(SELECT CASE WHEN count(*)=1 THEN min(id) END FROM (SELECT id FROM events WHERE project_id=?1 AND root_turn_id=?2 AND action_id=r.action_id AND kind='tool_result' AND id<?3 AND json_extract(payload,'$.resolution')='new_attempt' AND json_extract(payload,'$.next_action_id')=?4 LIMIT 2))
            FROM action_resolutions r JOIN tool_actions a ON a.id=r.action_id JOIN tool_actions n ON n.id=r.next_action_id
            WHERE r.next_action_id=?4 AND r.decision='new_attempt' AND a.project_id=?1 AND n.project_id=?1 AND a.agent_id=n.agent_id AND a.stage_run_id IS n.stage_run_id",
            params![project,root,n.id,a],|r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<i64>>(1)?))).optional()?,
        None=>None,
    } {
        let Some(resolution)=id else{return Ok(None)};
        (resolution,"new_attempt",format!("{origin} · next_action_id"))
    } else if n.kind.starts_with("model_request_") && m.parent.is_some() {
        (m.parent.unwrap_or_default(),"checkpoint","history.request_id · checkpoint.request_id".into())
    } else if n.kind == "resume" {
        let Some(parent) = m.parent else {
            return Ok(None);
        };
        (parent, "resume", "resume_from_turn_id".into())
    } else if let Some(req) = m.request.filter(|r| *r < n.id) {
        (
            req,
            "request",
            if let Some(a) = &n.action {
                if m.card.is_some() {format!("{} · request_id",action_proof(m))}else{format!("{a} · request_id")}
            } else if n.gap.as_deref()==Some("missing_action") {
                "seq[0]".into()
            } else {
                "request_id".into()
            },
        )
    } else if n.turn < n.id {
        (n.turn, "turn", "turn_id".into())
    } else {
        return Ok(None);
    };
    db.conn().query_row("SELECT created_at FROM events WHERE project_id=?1 AND root_turn_id=?2 AND id=?3 AND id<?4",
        params![project,root,from,n.id],|r|Ok(EvidenceEdge{from,to:n.id,relation:relation.into(),source,from_at:r.get(0)?})).optional()
}

fn action_proof(m: &Member) -> String {
    match &m.card {
        Some(q) => format!(
            "{q} · question_id ↔ {} · action_id",
            m.node.action.as_deref().unwrap_or_default()
        ),
        None => format!(
            "{} · action_id",
            m.node.action.as_deref().unwrap_or_default()
        ),
    }
}

fn interval_edge(
    db: &Db,
    project: &str,
    root: i64,
    m: &Member,
) -> rusqlite::Result<Option<EvidenceEdge>> {
    let n = &m.node;
    let (kind, sub, relation) = match n.kind.as_str() {
        "permission_allowed" | "permission_denied" => ("permission_asked", None, "approval_wait"),
        "tool_result" => ("system", Some("tool_execution_started"), "execution"),
        _ => return Ok(None),
    };
    if n.action.is_none() || n.gap.as_deref() == Some("missing_action") {
        return Ok(None);
    }
    // Require a unique start and the first matching endpoint. Verification
    // results and subsequent receipts cannot extend the initial execution.
    db.conn().query_row("SELECT id,created_at FROM events e WHERE e.project_id=?1 AND e.root_turn_id=?2 AND e.action_id=?3
        AND e.kind=?4 AND (?5 IS NULL OR json_extract(e.payload,'$.kind')=?5) AND e.id<?6
        AND NOT EXISTS (SELECT 1 FROM events x WHERE x.project_id=e.project_id AND x.root_turn_id=e.root_turn_id
        AND x.action_id=e.action_id AND x.id!=e.id AND x.id<?6 AND (x.kind=?4 AND (?5 IS NULL OR json_extract(x.payload,'$.kind')=?5)
        OR (?4='permission_asked' AND x.kind IN ('permission_allowed','permission_denied')) OR (?4='system' AND x.kind='tool_result')))
        AND (?4!='system' OR NOT EXISTS (SELECT 1 FROM events t WHERE t.project_id=?1 AND t.root_turn_id=?2
            AND t.action_id=?3 AND t.id<=?6 AND t.kind='system' AND json_extract(t.payload,'$.kind')='action_timing'))
        AND (?4!='system' OR NOT EXISTS (SELECT 1 FROM events r WHERE r.id=?6 AND
        (json_type(r.payload,'$.reconciliation_evidence') IS NOT NULL OR json_type(r.payload,'$.resolution') IS NOT NULL OR json_type(r.payload,'$.spilled') IS NOT NULL OR json_extract(r.payload,'$.state')='unknown')))",
        params![project,root,n.action,kind,sub,n.id],|r|Ok(EvidenceEdge{from:r.get(0)?,from_at:r.get(1)?,to:n.id,relation:relation.into(),source:action_proof(m)})).optional()
}

pub fn graph(
    db: &Db,
    project: &str,
    path: &Path,
    generation: u64,
    q: &EvidenceQuery,
) -> Result<EvidencePage, String> {
    graph_with_timing(db, project, path, generation, q, true)
}

// I11: offline exports may use persisted timing receipts, never a referenced journal.
pub(super) fn graph_with_timing(
    db: &Db,
    project: &str,
    path: &Path,
    generation: u64,
    q: &EvidenceQuery,
    observe_host: bool,
) -> Result<EvidencePage, String> {
    let tx = db
        .conn()
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let read = || -> rusqlite::Result<EvidencePage> {
        let max = covered(db, project)?;
        let water = q.water.unwrap_or(max);
        let (root,started_at):(i64,String)=tx.query_row("SELECT r.id,r.created_at FROM events e JOIN events r ON r.id=e.root_turn_id AND r.project_id=e.project_id
            AND r.root_turn_id=r.id AND r.kind='turn_started' WHERE e.project_id=?1 AND e.id=?2 AND e.id<=?3 AND ?3<=?4",
            params![project,q.event,water,max],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let path = path.to_string_lossy();
        let after = match &q.cursor {
            Some(c)
                if c.project_root == path
                    && c.generation == generation
                    && c.root == root
                    && c.water == water
                    && (root..=water).contains(&c.after) =>
            {
                c.after
            }
            Some(_) => return Err(rusqlite::Error::InvalidQuery),
            None if q.event != root => q.event - 1,
            None => 0,
        };
        let limit = q.limit.unwrap_or(100).clamp(1, 200) as usize;
        let mut stmt = tx.prepare(MEMBERS)?;
        let members = stmt.query_map(
            params![project, root, after, water, limit as i64 + 1],
            |r| {
                Ok(Member {
                    node: EvidenceNode {
                        id: r.get(0)?,
                        turn: r.get(1)?,
                        kind: r.get(2)?,
                        at: r.get(3)?,
                        tool: r.get(4)?,
                        action: r.get(5)?,
                        status: r.get(6)?,
                        gap: r.get(7)?,
                    },
                    request: r.get(8)?,
                    parent: r.get(9)?,
                    card: r.get(10)?,
                    spawn_from: r.get(11)?,
                    spawn_action: r.get(12)?,
                    task: r.get(13)?,
                })
            },
        )?;
        let mut nodes = vec![];
        let mut edges = vec![];
        let mut boundary = vec![];
        let mut loaded = HashSet::new();
        let mut resumes = 0;
        let mut partial = None;
        for m in members {
            let m = m?;
            if nodes.len() == limit {
                partial = Some("nodes".into());
                break;
            }
            if m.node.kind == "resume" {
                if resumes == 64 {
                    partial = Some("chain".into());
                    break;
                }
                resumes += 1;
            }
            let incoming = [
                edge(db, project, root, &m)?,
                interval_edge(db, project, root, &m)?,
            ];
            let mut external = vec![];
            for e in incoming.iter().flatten() {
                if !loaded.contains(&e.from)
                    && !boundary.contains(&e.from)
                    && !external.contains(&e.from)
                {
                    external.push(e.from);
                }
            }
            // Two incoming proofs per node give a structural maximum of 400
            // edges. Do not consume a node if its boundary proofs won't fit.
            if boundary.len() + external.len() > 100 {
                partial = Some("boundary".into());
                break;
            }
            boundary.extend(external);
            edges.extend(incoming.into_iter().flatten());
            loaded.insert(m.node.id);
            nodes.push(m.node);
        }
        let next = partial
            .as_ref()
            .and_then(|_| nodes.last())
            .map(|n| EvidenceCursor {
                project_root: path.into_owned(),
                generation,
                root,
                water,
                after: n.id,
            });
        let mut partial_actions = Vec::new();
        let mut action_timings = std::collections::BTreeMap::new();
        for node in &nodes {
            if let Some(action) = node.action.as_ref().filter(|_| node.gap.is_none()) {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    action_timings.entry(action.clone())
                {
                    let (rows, truncated) = crate::action_timing::read_intervals(
                        db,
                        project,
                        Some(root),
                        action,
                        water,
                        observe_host,
                    )?;
                    if truncated {
                        partial_actions.push(action.clone());
                    }
                    entry.insert(rows);
                }
            }
        }
        Ok(EvidencePage {
            partial_actions,
            action_timings,
            root,
            started_at,
            water,
            nodes,
            edges,
            boundary,
            partial,
            earlier: after >= root,
            next,
        })
    };
    let result = read().map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct EvidenceDetail {
    #[ts(type = "number")]
    pub event: i64,
    pub action: Option<String>,
    pub fields: Vec<EvidenceField>,
    pub action_timings: Vec<crate::action_timing::ActionInterval>,
    pub current_state: Option<String>,
    pub ledger_state: Option<String>,
    #[ts(type = "number | null")]
    pub known_cost_mc: Option<i64>,
    pub read_at: String,
    pub question: Option<String>,
    pub queued: Option<bool>,
    pub gap: Option<String>,
    pub truncated: bool,
    pub can_locate: bool,
    /// Reference only; pixels are read by the existing permission-bound desktop IPC.
    pub screenshot_path: Option<String>,
    #[ts(type = "number[]")]
    pub related_events: Vec<i64>,
    pub child_dispatch: Vec<super::children::ChildDispatchFact>,
    pub outside_water: bool,
}

impl EvidenceDetail {
    fn field(&mut self, name: &str, value: &Value) {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return,
        };
        if self.fields.len() >= 48 {
            self.truncated = true;
            return;
        }
        // I04 review: supplier errors can contain credentials in signed URLs,
        // headers or commands. Only fixed owner-denial reasons are displayable
        // free-form errors; other failures expose their recorded stable code.
        if (matches!(name, "error" | "action_error")
            && !matches!(text.as_str(), "owner denied" | "(owner): owner denied"))
            || crate::release_secret::suspected(&text)
            || text.contains("://") && (text.contains('?') || text.contains('@'))
        {
            self.truncated = true;
            return;
        }
        let mut iter = text.chars();
        let value = iter.by_ref().take(512).collect::<String>();
        self.truncated |= iter.next().is_some();
        self.fields.push(EvidenceField {
            name: name.into(),
            value,
        });
    }
}

pub fn detail(
    db: &Db,
    project: &str,
    path: &Path,
    root: i64,
    event: i64,
    water: i64,
) -> Result<EvidenceDetail, String> {
    let tx = db
        .conn()
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let read = || -> rusqlite::Result<EvidenceDetail> {
        let max = covered(db, project)?;
        let (kind,agent,stage,action,facts,body,read_at):(String,Option<String>,Option<String>,Option<String>,String,String,String)=tx.query_row(
          "SELECT kind,agent_id,stage_run_id,action_id,execution_facts,payload,datetime('now') FROM events
           WHERE id=?1 AND project_id=?2 AND root_turn_id=?3 AND id<=?4 AND ?4<=?5",
           params![event,project,root,water,max],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
        let facts: Value = serde_json::from_str(&facts).unwrap_or_default();
        let mut p: Value = serde_json::from_str(&body).unwrap_or_default();
        let checkpoint = p["kind"] == "model_request_checkpoint";
        let restricted = facts["tool"]
            .as_str()
            .is_some_and(|t| t.starts_with("computer_") || t.starts_with("browser_"));
        let mut d = EvidenceDetail {
            event,
            action: action.clone(),
            fields: vec![],
            action_timings: vec![],
            current_state: None,
            ledger_state: None,
            known_cost_mc: None,
            read_at,
            question: None,
            queued: None,
            gap: if p["discovery"] == true {
                Some("discovery".into())
            } else {
                facts["gap"].as_str().map(str::to_owned)
            },
            truncated: false,
            can_locate: !checkpoint && !restricted,
            screenshot_path: None,
            related_events: vec![],
            child_dispatch: vec![],
            outside_water: false,
        };
        // A desktop spill is opened only by the same size/path/digest gate.
        // Extract its local reference only; pixel and checkpoint contents
        // never enter the inspector DTO.
        if restricted && !checkpoint && p.get("spilled").is_some() {
            if let Some(body) = super::index::read_detail_spill(path, &p) {
                p = body;
            } else {
                d.gap = Some(
                    if p["bytes"].as_u64().is_some_and(|n| n > 256 * 1024) {
                        "size_limit"
                    } else {
                        "missing_spill"
                    }
                    .into(),
                );
            }
        }
        if checkpoint || restricted {
            if d.gap.is_none() {
                d.gap = Some("restricted".into());
            }
            if restricted && kind == "tool_result" {
                if let Some(saved) = p
                    .pointer("/result/output/result/screenshot_path")
                    .and_then(Value::as_str)
                {
                    let location = Path::new(saved);
                    let valid_name = location
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
                    if valid_name
                        && location.extension().is_some_and(|e| e == "png")
                        && location.parent()
                            == Some(path.join(".hexagon/computer-use/screenshots").as_path())
                    {
                        d.screenshot_path = Some(saved.into());
                    }
                }
            }
        } else if p.get("spilled").is_some() {
            if p["bytes"].as_u64().is_some_and(|n| n > 256 * 1024) {
                d.gap = Some("size_limit".into());
            } else if let Some(content) = super::index::read_detail_spill(path, &p) {
                p = content
            } else {
                d.gap = Some("missing_spill".into());
            }
        } else if facts["missing_payload"] == 1 {
            d.gap = Some("missing_spill".into());
        }
        for key in ["role", "reason", "question", "ledger", "attempt_id"] {
            d.field(key, &facts[key]);
        }
        if !checkpoint && !restricted {
            for key in [
                "code",
                "reason",
                "layer",
                "via",
                "state",
                "resolution",
                "executed",
                "reconciliation_evidence",
                "outcome_code",
            ] {
                d.field(key, &p[key]);
            }
            if kind == "system" && p["kind"] == "request_envelope" {
                for key in ["fingerprint", "model_slot"] {
                    d.field(key, &p[key]);
                }
                d.field("tool_definitions_sha", &p["params"]["tool_definitions_sha"]);
                for layer in p["layers"].as_array().into_iter().flatten().take(49) {
                    for key in ["level", "key", "sha"] {
                        d.field(key, &layer[key]);
                    }
                }
                for tool in p["tools"].as_array().into_iter().flatten().take(49) {
                    d.field("tool", tool);
                }
            }
        }
        if let Some(ledger) = facts["ledger"].as_str() {
            if let Some(id) = super::attempts::checkpoint_attempt(db, project, event, ledger)? {
                let (state,cost)=tx.query_row("SELECT request_state, CASE WHEN cost_known=1 THEN cost_millicents END FROM usage WHERE project_id=?1 AND id=?2",
                    params![project,id], |r| Ok((r.get(0)?,r.get(1)?)))?;
                d.ledger_state = state;
                d.known_cost_mc = cost;
            }
        }
        if let Some(a) = action.as_ref() {
            let record = tx
                .query_row(
                    "SELECT state,input_digest,question_id,substr(error,1,513) FROM tool_actions
                WHERE id=?1 AND project_id=?2 AND agent_id IS ?3 AND stage_run_id IS ?4",
                    params![a, project, agent, stage],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((state, digest, q, error)) = record {
                let (rows, truncated) =
                    crate::action_timing::intervals(db, project, Some(root), a, water)?;
                d.action_timings = rows;
                d.truncated |= truncated;
                let mut stmt=tx.prepare("SELECT id FROM events WHERE project_id=?1 AND root_turn_id=?2 AND action_id=?3 AND id!=?4 AND id<=?5 ORDER BY id LIMIT 33")?;
                let related = stmt
                    .query_map(params![project, root, a, event, water], |r| {
                        r.get::<_, i64>(0)
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                d.truncated |= related.len() > 32;
                d.related_events = related.into_iter().take(32).collect();
                d.outside_water=tx.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND root_turn_id=?2 AND action_id=?3 AND id>?4)",params![project,root,a,water],|r|r.get(0))?;
                d.current_state = Some(state);
                d.field("input_digest", &Value::String(digest));
                if !restricted {
                    if let Some(error) = error {
                        d.field("action_error", &Value::String(error));
                    }
                    if kind == "tool_called" {
                        // Only project scalar fields of the scrubbed event.
                        // The canonical tool_actions.input_json can contain credentials.
                        for key in [
                            "path", "bytes", "command", "cmd", "cwd", "query", "pattern", "name",
                            "line", "offset", "limit",
                        ] {
                            d.field(key, &p["input"][key]);
                        }
                    }
                    if kind == "tool_result" {
                        for key in ["code", "error"] {
                            d.field(key, &p["result"][key]);
                        }
                        // fs_read keeps content and total_lines, not bytes.
                        // Show saved metadata and mark the withheld file body.
                        d.truncated |= p["result"]["output"].get("content").is_some();
                        for key in [
                            "status",
                            "bytes",
                            "exit_code",
                            "path",
                            "count",
                            "executed",
                            "total_lines",
                        ] {
                            d.field(key, &p["result"]["output"][key]);
                        }
                    }
                }
                if let Some(q) = q {
                    if crate::cards::permission_action(
                        db,
                        project,
                        agent.as_deref(),
                        stage.as_deref(),
                        &q,
                    )?
                    .as_ref()
                        == Some(a)
                    {
                        d.question = Some(q);
                    }
                }
                if let Some(review) = crate::cards::action_review_item(
                    db,
                    project,
                    agent.as_deref(),
                    stage.as_deref(),
                    a,
                )? {
                    d.question = Some(review);
                }
                if let Some(next) = p["next_action_id"].as_str() {
                    let verified:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM action_resolutions r JOIN tool_actions n ON n.id=r.next_action_id WHERE r.action_id=?1 AND r.next_action_id=?2 AND r.decision='new_attempt' AND n.project_id=?3 AND n.agent_id IS ?4 AND n.stage_run_id IS ?5)",params![a,next,project,agent,stage],|r|r.get(0))?;
                    if verified {
                        d.field("next_action_id", &p["next_action_id"]);
                    }
                }
            } else {
                d.gap = Some("missing_action".into());
            }
        } else if matches!(kind.as_str(), "tool_called" | "tool_result") {
            d.gap = Some("missing_action".into());
        }
        if d.question.is_none() {
            d.question = facts["question"].as_str().map(str::to_owned);
        }
        if let Some(q) = &d.question {
            d.queued = crate::cards::question_queued_for_agent(db, project, agent.as_deref(), q)?;
        }
        let call = facts["spawn_call"]
            .as_i64()
            .or_else(|| (kind == "tool_called" && facts["tool"] == "subagent").then_some(event));
        if let Some(call) = call {
            let (rows, truncated, outside) =
                super::children::facts(db, project, root, call, water)?;
            d.truncated |= truncated;
            d.outside_water |= outside;
            d.child_dispatch = rows;
            if event != call {
                d.related_events.push(call);
                d.field("parent_action", &facts["spawn_action"]);
                d.field("parent_turn", &facts["parent_turn"]);
            }
            if d.child_dispatch.is_empty() && !outside && d.gap.is_none() {
                d.gap = Some("missing_dispatch".into());
            }
        } else if facts["role"] == "child" && d.gap.is_none() {
            d.gap = Some("missing_dispatch".into());
        }
        Ok(d)
    };
    let result = read().map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct DetachedActionTiming {
    pub truncated: bool,
    pub action: String,
    pub state: String,
    pub intervals: Vec<crate::action_timing::ActionInterval>,
}

pub fn detached_action_timing(
    db: &Db,
    project: &str,
    event: i64,
) -> Result<Option<DetachedActionTiming>, String> {
    let tx = db
        .conn()
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let read = || -> rusqlite::Result<Option<DetachedActionTiming>> {
        let water = covered(db, project)?;
        let row:Option<(String,String)>=tx.query_row("SELECT e.action_id,a.state FROM events e JOIN tool_actions a ON e.action_id=a.id AND e.project_id=a.project_id AND e.agent_id IS a.agent_id AND e.stage_run_id IS a.stage_run_id WHERE e.id=?1 AND e.project_id=?2 AND e.id<=?3 AND e.root_turn_id IS NULL AND e.execution_facts IS NOT NULL AND e.kind IN ('tool_called','tool_result')",params![event,project,water],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        row.map(|(action, state)| {
            let (intervals, truncated) =
                crate::action_timing::intervals(db, project, None, &action, water)?;
            Ok(DetachedActionTiming {
                intervals,
                truncated,
                action,
                state,
            })
        })
        .transpose()
    };
    let result = read().map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}
