//! I03 rebuildable relations. Earlier validated start rows are the induction
//! step: each append checks one strictly older parent, including long chains.
use crate::db::Db;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::{
    io::{self, BufReader, Read},
    path::Path,
};

// R2C 防混线（spec §4.3）：kernel 翻译行（source='kernel'）永不被 legacy
// execution 索引派生——其 turn 语义独立成体系，进链即幽灵 activation。
// exporter 写行 execution_facts 恒 NULL，无排除谓词会被 advance() 当
// 待索引行吃掉并错误派生 root/turn/action（审计抓获 2026-12-12）。
pub(super) const PENDING: &str = "execution_facts IS NULL AND (source IS NULL OR source!='kernel') AND kind IN ('turn_started','turn_finished','turn_failed','system','tool_called','tool_result','permission_asked','permission_allowed','permission_denied')";

#[derive(Default)]
pub(crate) struct Relations {
    pub root: Option<i64>,
    pub turn: Option<i64>,
    pub request: Option<i64>,
    pub action: Option<String>,
    pub facts: Option<String>,
}

pub(crate) struct Scope<'a> {
    pub project: &'a str,
    pub agent: Option<&'a str>,
    pub stage: Option<&'a str>,
    pub before: i64,
}

struct Start {
    root: Option<i64>,
    role: Option<String>,
    gap: Option<String>,
}

impl Scope<'_> {
    fn start(&self, db: &Db, id: i64) -> rusqlite::Result<Option<Start>> {
        db.conn().query_row(
            "SELECT root_turn_id,json_extract(execution_facts,'$.role'),json_extract(execution_facts,'$.gap')
             FROM events WHERE id=?1 AND id<?2 AND kind='turn_started' AND project_id=?3 AND agent_id IS ?4 AND stage_run_id IS ?5",
            params![id,self.before,self.project,self.agent,self.stage],
            |r| Ok(Start { root:r.get(0)?, role:r.get(1)?, gap:r.get(2)? })).optional()
    }
}

fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty() && s.len() <= 128)
}

fn old_wait_question(p: &Value) -> Option<&str> {
    // Pre-I03 Debug formatting is recognizable only for this closed ID
    // spelling. Arbitrary strings and all other legacy outcomes stay unknown.
    let q = p["outcome"]
        .as_str()?
        .strip_prefix("Ok(AwaitingPermission(\"")?
        .strip_suffix("\"))")?;
    let number = q.strip_prefix('q')?;
    (!number.is_empty() && number.len() <= 20 && number.bytes().all(|b| b.is_ascii_digit()))
        .then_some(q)
}

pub(crate) fn derive(
    db: &Db,
    scope: Scope<'_>,
    kind: &str,
    p: &Value,
) -> rusqlite::Result<Relations> {
    let mut links = Relations::default();
    let mut facts = json!({});
    let root = p["activation_root_turn_id"].as_i64();
    let parent = p["resume_from_turn_id"].as_i64();
    let child = p["subagent"].as_bool();
    let missing = p.get("spilled").is_some() || p.get("truncated_payload").is_some();
    if missing {
        facts["gap"] = json!("missing_spill");
        facts["missing_payload"] = json!(1);
    }
    if matches!(kind, "turn_started" | "turn_finished" | "turn_failed") && !missing {
        facts["subagent"] = json!(child.unwrap_or(false));
    }
    if kind == "turn_started" {
        facts["role"] = json!("root");
        // False negatives leave a visible incomplete row. A false positive
        // attributes another activation's decisions and costs to this one.
        if missing
            || !p.is_object()
            || scope.agent.is_none()
            || (!p["subagent"].is_null() && child.is_none())
        {
            if !missing {
                facts["gap"] = json!("invalid_chain");
            }
        } else if child == Some(true)
            || !p["resume_from_turn_id"].is_null()
            || !p["activation_root_turn_id"].is_null()
        {
            let candidate = if child == Some(true) && parent.is_none() {
                root
            } else {
                parent
            };
            let start = match candidate {
                Some(id) => scope.start(db, id)?,
                None => None,
            };
            if start.as_ref().is_some_and(|s| s.role.is_none()) {
                return Ok(links); // predecessor queued for backfill
            }
            let valid = root.is_some()
                && start.as_ref().is_some_and(|s| {
                    s.root == root
                        && s.gap.is_none()
                        && matches!(s.role.as_deref(), Some("root" | "resume"))
                })
                && if child == Some(true) {
                    candidate == root && p["resume_from_turn_id"].is_null()
                } else {
                    child == Some(false)
                };
            if valid {
                links.root = root;
                if child == Some(false) {
                    facts["parent"] = json!(parent);
                    // R11: keep a bounded retry identity when a long instruction spills.
                    if let Some(envelope) = p["closeout_retry_of"].as_i64() {
                        facts["closeout_retry_of"] = json!(envelope);
                    }
                }
                facts["role"] = json!(if child == Some(true) {
                    "child"
                } else {
                    "resume"
                });
            } else {
                facts["gap"] = json!("invalid_chain");
            }
        } else if child != Some(false) || p.get("activation_root_turn_id").is_none() {
            facts["gap"] = json!("legacy");
        }
    } else {
        let subkind = p["kind"].as_str();
        let envelope = kind == "system" && subkind == Some("request_envelope");
        let terminal = matches!(kind, "turn_finished" | "turn_failed");
        let checkpoint = kind == "system" && subkind == Some("model_request_checkpoint");
        if kind == "system" && subkind == Some(crate::artist_proposal::IMAGE_REQUEST) {
            facts["image_request"] = json!(true);
            facts["proposal"] = json!(identifier(&p["proposal_id"]));
        }
        if envelope {
            facts["envelope"] = json!(true);
        }
        let observation = kind == "system" && subkind == Some("activation_observation");
        let recovery = kind == "system"
            && matches!(
                subkind,
                Some(
                    "model_request_failed"
                        | "model_request_recovered"
                        | "model_request_retrying"
                        | "model_request_superseded"
                )
            )
            && p["purpose"] == "turn";
        let qid = identifier(&p["recovery_id"]);
        let mut turn = p["turn_id"].as_i64();
        if recovery {
            if let Some(qid) = qid {
                // Historical recovery events contained a card id but no turn.
                // Its persisted packet carries the original role-turn identity.
                let origin = crate::cards::recovery_origin(
                    db,
                    scope.project,
                    scope.agent,
                    scope.stage,
                    qid,
                )?;
                if turn.is_none() {
                    turn = origin;
                }
                if turn != origin {
                    turn = None;
                }
                facts["question"] = json!(qid);
                facts["reason"] = json!(identifier(&p["code"]).or_else(|| p["history"]
                    .as_array()?
                    .last()
                    .and_then(|h| identifier(&h["code"]))));
                facts["recovery"] = json!(true);
                if let Some(request) = p["history"]
                    .as_array()
                    .and_then(|h| h.last())
                    .and_then(|last| identifier(&last["request_id"]))
                {
                    if let Some(turn) = turn {
                        // Only one earlier checkpoint with this immutable request ID and
                        // turn can prove the relation. The card's current checkpoint may
                        // already describe a more recent retry.
                        let checkpoint:Option<i64>=db.conn().query_row("SELECT CASE WHEN count(*)=1 THEN min(id) END FROM (SELECT id FROM events
                            WHERE project_id=?1 AND turn_id=?2 AND id<?3 AND agent_id IS ?4 AND stage_run_id IS ?5
                            AND json_extract(execution_facts,'$.ledger')=?6 AND kind='system' AND json_extract(payload,'$.kind')='model_request_checkpoint' LIMIT 2)",
                            params![scope.project,turn,scope.before,scope.agent,scope.stage,request],|r|r.get(0))?;
                        facts["checkpoint"] = json!(checkpoint);
                    }
                }
            }
        }
        if envelope || terminal || checkpoint || observation || recovery {
            if let Some(id) = turn {
                if let Some(s) = scope.start(db, id)? {
                    if s.role.is_none() {
                        return Ok(links);
                    }
                    if (p["activation_root_turn_id"].is_null() || root == s.root)
                        && (p["subagent"].is_null()
                            || child == Some(s.role.as_deref() == Some("child")))
                    {
                        links.turn = Some(id);
                        links.root = s.root;
                    }
                }
            }
        }
        if terminal {
            facts["status"] = json!(match p["outcome_code"].as_str() {
                Some("finished") if kind == "turn_finished" => "ended",
                Some("awaiting_permission" | "held_for_choice") if kind == "turn_finished" =>
                    "waiting",
                Some("stopped" | "suspended") if kind == "turn_failed" => "stopped",
                Some("failed" | "truncated") if kind == "turn_failed" => "failed",
                None if kind == "turn_finished" && old_wait_question(p).is_some() => "waiting",
                None if kind == "turn_finished" && p["outcome"] == "Ok(Finished)" => "ended",
                None if kind == "turn_failed" && p["outcome"] == "Ok(Truncated)" => "failed",
                _ if kind == "turn_failed"
                    && (p["outcome"] == "Ok(Interrupted)"
                        || p["reason"] == "interrupted_shutdown") =>
                    "stopped",
                _ => "unknown",
            });
            facts["question"] =
                json!(identifier(&p["question_id"]).or_else(|| old_wait_question(p)));
            facts["reason"] = json!(identifier(&p["code"]).or_else(|| identifier(&p["reason"])));
        }
        if checkpoint {
            facts["ledger"] = json!(identifier(&p["request_id"]));
        }
        let retry = kind == "system"
            && matches!(
                subkind,
                Some("provider_retry" | "net_wait_enter" | "net_wait_exit")
            );
        let mut request = (observation || retry)
            .then(|| p["request_id"].as_i64())
            .flatten();
        let permission = matches!(
            kind,
            "permission_asked" | "permission_allowed" | "permission_denied"
        );
        let mut action_id = identifier(&p["action_id"]).map(str::to_owned);
        if permission {
            if let Some(q) = identifier(&p["question_id"]) {
                let verified = crate::cards::permission_action(
                    db,
                    scope.project,
                    scope.agent,
                    scope.stage,
                    q,
                )?;
                if action_id.is_some() && action_id != verified {
                    action_id = None;
                } else {
                    action_id = verified;
                }
                if action_id.is_some() {
                    facts["question"] = json!(q);
                    facts["permission_via_card"] = json!(true);
                }
            }
        }
        if matches!(kind, "tool_called" | "tool_result")
            || permission
            || (kind == "system"
                && matches!(
                    subkind,
                    Some("tool_execution_started" | crate::action_timing::KIND)
                ))
        {
            if let Some(action) = action_id.as_deref() {
                let binding:Option<(Option<i64>,String,String)>=db.conn().query_row(
                    "SELECT request_id,tool,tool_call_id FROM tool_actions WHERE id=?1 AND project_id=?2 AND agent_id IS ?3 AND stage_run_id IS ?4",
                    params![action,scope.project,scope.agent,scope.stage],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
                if let Some((req, tool, call_id)) = binding {
                    // I04 review: neither an action id nor a provider seq wins a
                    // contradiction. Misattribution is worse than a missing edge.
                    if kind == "tool_called"
                        && req.is_some()
                        && !p["seq"].is_null()
                        && p["seq"]
                            .as_str()
                            .and_then(|s| serde_json::from_str::<(i64, String)>(s).ok())
                            != req.map(|id| (id, call_id))
                    {
                        facts["gap"] = json!("invalid_chain");
                        links.facts = Some(facts.to_string());
                        return Ok(links);
                    }
                    if p["tool"].as_str().is_some_and(|claimed| claimed != tool) {
                        facts["gap"] = json!("invalid_chain");
                        links.facts = Some(facts.to_string());
                        return Ok(links);
                    }
                    // A successor has no provider request of its own. Only a
                    // persisted owner resolution can attach this new attempt.
                    request = match req {
                        Some(id) => Some(id),
                        None => db.conn().query_row("SELECT e.request_event_id FROM action_resolutions r JOIN tool_actions a ON a.id=r.action_id
                            JOIN events e ON e.project_id=a.project_id AND e.action_id=a.id AND e.id<?5 AND e.agent_id IS a.agent_id AND e.stage_run_id IS a.stage_run_id
                              AND e.kind='tool_result' AND json_extract(e.payload,'$.resolution')='new_attempt' AND json_extract(e.payload,'$.next_action_id')=?1
                            WHERE r.next_action_id=?1 AND r.decision='new_attempt' AND a.project_id=?2 AND a.agent_id IS ?3 AND a.stage_run_id IS ?4",
                            params![action,scope.project,scope.agent,scope.stage,scope.before],|r|r.get(0)).optional()?.flatten()
                    };
                    links.action = Some(action.into());
                    facts["tool"] = json!(tool);
                } else if db.conn().query_row(
                    "SELECT EXISTS(SELECT 1 FROM tool_actions WHERE id=?1)",
                    [action],
                    |r| r.get::<_, bool>(0),
                )? {
                    // A known foreign action contradicts even a valid local seq.
                    facts["gap"] = json!("invalid_chain");
                    links.facts = Some(facts.to_string());
                    return Ok(links);
                }
            }
        }
        if kind == "tool_called" && links.action.is_none() {
            // I04: the host serializes (request event, provider call ID) as
            // seq. Keep the call observable if the mutable action is missing.
            if let Some((req, _)) = p["seq"]
                .as_str()
                .and_then(|s| serde_json::from_str::<(i64, String)>(s).ok())
            {
                request = Some(req);
                facts["gap"] = json!("missing_action");
                facts["tool"] = json!(identifier(&p["tool"]));
            }
        }
        if let Some(req) = request {
            let binding=db.conn().query_row("SELECT root_turn_id,turn_id,execution_facts IS NULL,json_extract(execution_facts,'$.envelope')=1 FROM events
                WHERE id=?1 AND id<?2 AND project_id=?3 AND agent_id IS ?4 AND stage_run_id IS ?5 AND kind='system'",
                params![req,scope.before,scope.project,scope.agent,scope.stage], |r|Ok((r.get::<_,Option<i64>>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,bool>(2)?,r.get::<_,Option<bool>>(3)?))).optional()?;
            if let Some((r, t, pending, envelope)) = binding {
                if pending {
                    return Ok(Relations::default());
                }
                if envelope == Some(true)
                    && (!observation || (links.turn.is_some() && links.turn == t))
                {
                    if retry {
                        if let Some(id) = identifier(&p["attempt_id"]) {
                            let verified: bool = db.conn().query_row("SELECT EXISTS(SELECT 1 FROM usage WHERE project_id=?1 AND request_id=?2 AND origin_event_id=?3 AND origin_kind='request_envelope' AND record_kind='request')",params![scope.project,id,req],|r|r.get(0))?;
                            if verified {
                                facts["attempt_id"] = json!(id);
                            }
                        }
                    }
                    links.request = Some(req);
                    links.root = r;
                    links.turn = t;
                }
            }
        }
    }
    if (kind == "turn_started" && facts["role"] == "child" && !p["child_origin"].is_null())
        || (kind == "system"
            && matches!(
                p["kind"].as_str(),
                Some("child_dispatch" | "child_dispatch_outcome")
            ))
    {
        // I06 review: a newly resumed dispatch may overtake the migration
        // queue. Classifying absent indexed predecessors as invalid here
        // permanently lost real links. Backfill processes strict ID order.
        if db.conn().query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND id<?2 AND {PENDING})"
            ),
            params![scope.project, scope.before],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Relations::default());
        }
        super::children::derive(db, &scope, kind, p, &mut links, &mut facts)?;
    }
    links.facts = Some(facts.to_string());
    Ok(links)
}

// I03 review: a valid historical event may exceed 8 MiB. Stream its digest
// and deserialize only the small set of relation fields; skip prompt/output
// bodies in the reader without buffering the whole file.
struct HashReader {
    file: std::fs::File,
    hash: u64,
}
impl Read for HashReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        for b in &buf[..n] {
            self.hash = (self.hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
        Ok(n)
    }
}
// Historical recovery events can contain long messages for many attempts.
// Only the final attempt's immutable request and reason participate in a proof.
#[derive(serde::Deserialize, serde::Serialize)]
struct HistoryProof {
    code: Option<String>,
    request_id: Option<String>,
}
struct HistoryTail(Option<HistoryProof>);
impl<'de> serde::Deserialize<'de> for HistoryTail {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = HistoryTail;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a recovery history")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<HistoryTail, A::Error> {
                let mut tail = None;
                while let Some(attempt) = seq.next_element::<HistoryProof>()? {
                    tail = Some(attempt);
                }
                Ok(HistoryTail(tail))
            }
        }
        d.deserialize_seq(Visitor)
    }
}
struct Fields(Value);
impl<'de> serde::Deserialize<'de> for Fields {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Fields;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a host event object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Fields, A::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "history" {
                        let tail = map.next_value::<HistoryTail>()?;
                        fields.insert(key, json!(tail.0.into_iter().collect::<Vec<_>>()));
                    } else if matches!(
                        key.as_str(),
                        "kind"
                            | "subagent"
                            | "turn_id"
                            | "activation_root_turn_id"
                            | "resume_from_turn_id"
                            | "closeout_retry_of"
                            | "outcome"
                            | "outcome_code"
                            | "reason"
                            | "code"
                            | "question_id"
                            | "recovery_id"
                            | "request_id"
                            | "child_origin"
                            | "parent_action"
                            | "parent_call"
                            | "task_id"
                            | "dispatch_state"
                            | "attempt_id"
                            | "action_id"
                            | "purpose"
                            | "proposal_id"
                            | "tool"
                            | "seq"
                    ) {
                        fields.insert(key, map.next_value()?);
                    } else {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(Fields(Value::Object(fields)))
            }
        }
        d.deserialize_map(Visitor)
    }
}

// Trust only the content-addressed name written by this project's spill
// writer. Pin every directory component and check content before projecting.
fn verified_reader(root: &Path, p: &Value) -> Option<(HashReader, u64)> {
    let raw = p["spilled"].as_str()?;
    let path = Path::new(raw);
    let name = path.file_name()?.to_str()?;
    let expected = name
        .strip_prefix("event-")
        .and_then(|n| n.strip_suffix(".json"))
        .filter(|n| n.len() == 16)
        .and_then(|n| u64::from_str_radix(n, 16).ok());
    if path != root.join(".hexagon/spill").join(name) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let file = crate::tools::host::open_readonly(&root.join(".hexagon/spill").join(name)).ok()?;
    if file.metadata().ok()?.len() != p["bytes"].as_u64()? {
        return None;
    }
    Some((
        HashReader {
            file,
            hash: 0xcbf29ce484222325,
        },
        expected?,
    ))
}

pub(in crate::trace) fn verified_spill_bytes(root: &Path, p: &Value) -> Option<Vec<u8>> {
    let (reader, expected) = verified_reader(root, p)?;
    let bytes = p["bytes"].as_u64()?;
    let mut bounded = reader.take(bytes.checked_add(1)?);
    let mut content = Vec::new();
    bounded.read_to_end(&mut content).ok()?;
    (content.len() as u64 == bytes && bounded.into_inner().hash == expected).then_some(content)
}
pub(super) fn read_detail_spill(root: &Path, p: &Value) -> Option<Value> {
    if p["bytes"].as_u64()? > 256 * 1024 {
        return None;
    }
    serde_json::from_slice(&verified_spill_bytes(root, p)?).ok()
}

pub(crate) fn hydrate(root: &Path, p: Value) -> Value {
    let Some((mut reader, expected)) = verified_reader(root, &p) else {
        return p;
    };
    match serde_json::from_reader::<_, Fields>(BufReader::new(&mut reader)) {
        Ok(Fields(fields)) if reader.hash == expected => fields,
        _ => p,
    }
}

pub fn advance(db: &Db, project: &str, root: &Path) -> rusqlite::Result<usize> {
    let tx =
        rusqlite::Transaction::new_unchecked(db.conn(), rusqlite::TransactionBehavior::Immediate)?;
    let sql=format!("SELECT id,kind,agent_id,stage_run_id,payload FROM events WHERE project_id=?1 AND {PENDING} ORDER BY id LIMIT 64");
    let ids = tx
        .prepare(&sql)?
        .query_map([project], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, kind, agent, stage, text) in &ids {
        let p = hydrate(root, serde_json::from_str(text).unwrap_or(Value::Null));
        let l = derive(
            db,
            Scope {
                project,
                agent: agent.as_deref(),
                stage: stage.as_deref(),
                before: *id,
            },
            kind,
            &p,
        )?;
        // R2C-exempt: mutation 目标行全部来自上方 PENDING 扫描（已带 source
        // 排除谓词）——kernel 行进不了 ids 集合，逐行 id 键控无另开命中面。
        tx.execute("UPDATE events SET root_turn_id=CASE WHEN kind='turn_started' THEN coalesce(?1,id) ELSE ?1 END,
            turn_id=CASE WHEN kind='turn_started' THEN id ELSE ?2 END,
            request_event_id=CASE WHEN json_extract(?5,'$.envelope')=1 THEN id ELSE ?3 END,
            action_id=?4, execution_facts=?5 WHERE id=?6",params![l.root,l.turn,l.request,l.action,l.facts,id])?;
    }
    tx.commit()?;
    Ok(ids.len())
}
