//! R05 / ADR 0097. Observations explain completed work and never grant a load.
use super::{governance::hash, storage::LoadingView, ExperienceLimits, ExperienceSource};
use crate::{
    db::Db,
    skills::Skill,
    tools::ToolContext,
    trace::{EventKind, TraceError},
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub(crate) const KIND: &str = "experience_load_observed";

#[derive(Debug, Serialize, Deserialize)]
pub struct LoadCandidate {
    pub entry_id: String,
    pub revision: u32,
    pub state: String,
    pub match_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_basis: Option<super::ExperiencePathBasis>,
    pub sources: Vec<ExperienceSource>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Materialization {
    pub project_id: String,
    pub agent_id: String,
    pub activation_root_turn_id: Option<i64>,
    pub turn_id: Option<i64>,
    pub stage_run_id: Option<String>,
    pub action_id: String,
    pub skill: String,
    /// Revision parsed for the ordinary skill instructions.
    pub skill_revision: String,
    /// Independently observed project file used to verify governed blocks.
    pub entry_source_revision: Option<String>,
    pub source_scope: String,
    pub matched_stage_run_id: Option<String>,
    pub delivered_path_count: Option<usize>,
    pub observed_path_count: Option<usize>,
    pub candidate_count: usize,
    pub loaded_count: usize,
    pub legacy_sections: u32,
    pub limits: Option<ExperienceLimits>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExperienceLoadAudit {
    Unknown,
    Observed {
        materialization_id: i64,
        materialization: Box<Materialization>,
        candidates: Vec<LoadCandidate>,
        /// Positive HTTP receipts only. Absence is not proof that nothing was sent.
        confirmed_requests: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct LastRepositoryLoad {
    pub agent_id: String,
    #[ts(type = "number")]
    pub root_turn_id: i64,
    pub match_reason: String,
}

/// The settings reader has no activation. Only an actual materialization
/// provides an instance-specific historical reason for this reviewed version.
pub(super) fn last_repository_load(
    db: &Db,
    project: &str,
    skill: &str,
    entry: &str,
    revision: u32,
) -> rusqlite::Result<Option<LastRepositoryLoad>> {
    db.conn().query_row(
        "SELECT e.agent_id, json_extract(e.payload,'$.activation_root_turn_id'), json_extract(c.value,'$.match_reason')
         FROM experience_load_receipts r JOIN events e ON e.id=r.event_id
         JOIN tool_actions a ON a.id=r.action_id AND a.project_id=e.project_id AND a.agent_id=e.agent_id
         JOIN json_each(r.candidates_json) c
         WHERE e.project_id=?1 AND e.kind='system' AND json_extract(e.payload,'$.kind')='experience_load_observed'
           AND json_extract(e.payload,'$.phase')='materialized' AND json_extract(e.payload,'$.action_id')=a.id
           AND a.tool='load_skill' AND a.state='succeeded' AND json_extract(e.payload,'$.skill')=?2
           AND json_type(e.payload,'$.activation_root_turn_id')='integer'
           AND json_extract(c.value,'$.path_basis')='repository_observed'
           AND json_extract(c.value,'$.entry_id')=?3 AND json_extract(c.value,'$.revision')=?4
         ORDER BY e.id DESC LIMIT 1",
        params![project,skill,entry,revision],
        |r| Ok(LastRepositoryLoad {agent_id:r.get(0)?,root_turn_id:r.get(1)?,match_reason:r.get(2)?}),
    ).optional()
}

pub(crate) fn materialized(
    db: &Db,
    ctx: &ToolContext,
    skill: &Skill,
    view: &LoadingView,
    output: &Value,
) {
    let Some(action) = &ctx.action_key else {
        return;
    };
    let result = (|| -> Result<(), TraceError> {
        let scope = if skill.path.as_os_str().is_empty() {
            "builtin"
        } else if skill
            .path
            .starts_with(ctx.repo_root.join(".hexagon/skills"))
        {
            "project"
        } else {
            "global"
        };
        let mut header = json!({
            "kind": KIND, "phase":"materialized", "request_id":Value::Null,
            "project_id":ctx.project_id, "agent_id":ctx.agent_id, "action_id":action,
            "activation_root_turn_id":ctx.activation_root_turn_id, "turn_id":ctx.trigger_turn_id,
            "stage_run_id":ctx.stage_run_id, "skill":skill.name, "skill_revision":skill.source_digest,
            "source_scope":scope, "limits":view.limits, "candidate_count":view.entries.len(),
            "observed_path_count":view.observed_paths,"entry_source_revision":view.entry_source_revision,"matched_stage_run_id":view.matched_stage,"delivered_path_count":view.delivered_paths,
            "legacy_sections":view.legacy_sections
        });
        header["loaded_count"] = json!(view
            .entries
            .iter()
            .filter(|v| v.match_reason == "matched")
            .count());
        let decisions: Vec<_> = view
            .entries
            .iter()
            .map(|v| LoadCandidate {
                entry_id: v.entry.entry_id.clone(),
                revision: v.entry.revision,
                state: v.state.clone(),
                match_reason: v.match_reason.clone(),
                path_basis: (!v.entry.conditions.paths.is_empty())
                    .then_some(v.entry.conditions.path_basis),
                sources: v.entry.sources.clone(),
            })
            .collect();
        let digest = hash(&output.to_string());
        let tx = db.conn().unchecked_transaction()?;
        let event = db.append_event(
            &ctx.project_id,
            EventKind::System,
            header,
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
        tx.execute("INSERT INTO experience_load_receipts(action_id,event_id,result_digest,candidates_json) VALUES (?1,?2,?3,?4)",
            params![action,event,digest,serde_json::to_string(&decisions)?])?;
        tx.commit()?;
        Ok(())
    })();
    if result.is_err() {
        note_gap(ctx);
    }
}

fn note_gap(ctx: &ToolContext) {
    crate::diag::note(
        crate::diag::CLASS_HOST,
        true,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "experience_load_observed",
        "receipt_unavailable",
        std::time::Instant::now(),
    );
}

pub fn read(db: &Db, project: &str, action: &str) -> Result<ExperienceLoadAudit, TraceError> {
    let row: Option<(i64, String, String)> = db
        .conn()
        .query_row(
            "SELECT e.id,e.payload,r.candidates_json FROM experience_load_receipts r
         JOIN events e ON e.id=r.event_id WHERE r.action_id=?1 AND e.project_id=?2",
            params![action, project],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, header, candidates)) = row else {
        return Ok(ExperienceLoadAudit::Unknown);
    };
    let mut stmt=db.conn().prepare("SELECT json_extract(payload,'$.request_id') FROM events
        WHERE project_id=?1 AND kind='system' AND json_extract(payload,'$.kind')='experience_load_observed'
        AND json_extract(payload,'$.phase')='delivered' AND json_extract(payload,'$.materialization_id')=?2 ORDER BY id")?;
    let confirmed_requests = stmt
        .query_map(params![project, id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ExperienceLoadAudit::Observed {
        materialization_id: id,
        materialization: serde_json::from_str(&header)?,
        candidates: serde_json::from_str(&candidates)?,
        confirmed_requests,
    })
}

/// Inspect only tool-result bytes in the HTTP JSON accepted by the endpoint.
/// Plain text echoes, skipped history, error results and admission failures
/// cannot witness delivery. IDs are scoped to their assistant tool batch.
pub(crate) fn accepted_results(body: &Value) -> BTreeSet<(String, String)> {
    let mut ids = HashSet::new();
    let mut results = BTreeSet::new();
    for msg in body["messages"].as_array().into_iter().flatten() {
        match msg["role"].as_str() {
            Some("assistant") => {
                ids.clear();
                let openai = msg["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| (&c["id"], &c["function"]["name"]));
                let anthropic = msg["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["type"] == "tool_use")
                    .map(|c| (&c["id"], &c["name"]));
                let mut seen = HashSet::new();
                for (id, name) in openai.chain(anthropic) {
                    let Some(id) = id.as_str() else { continue };
                    if !seen.insert(id) {
                        ids.remove(id);
                    } else if name == "load_skill" {
                        ids.insert(id);
                    }
                }
            }
            Some("tool") => {
                record_result(
                    &mut ids,
                    &mut results,
                    &msg["tool_call_id"],
                    &msg["content"],
                );
            }
            Some("user") => {
                for block in msg["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" || block["is_error"] != false {
                        continue;
                    }
                    if let Some([part]) = block["content"].as_array().map(Vec::as_slice) {
                        if part["type"] == "text" {
                            record_result(
                                &mut ids,
                                &mut results,
                                &block["tool_use_id"],
                                &part["text"],
                            );
                        }
                    }
                }
                ids.clear();
            }
            _ => ids.clear(),
        }
    }
    results
}

fn record_result(
    ids: &mut HashSet<&str>,
    results: &mut BTreeSet<(String, String)>,
    id: &Value,
    content: &Value,
) {
    if let (Some(id), Some(text)) = (id.as_str(), content.as_str()) {
        if ids.remove(id) {
            results.insert((id.to_owned(), hash(text)));
        }
    }
}

#[derive(Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(crate) struct WireLoad {
    call: String,
    digest: String,
    action: Option<String>,
}

pub(crate) fn bind_results(
    req: &crate::provider::ChatRequest,
    accepted: BTreeSet<(String, String)>,
) -> BTreeSet<WireLoad> {
    use crate::provider::{ContentBlock, Role};
    let mut receipts = BTreeSet::new();
    for (call, digest) in accepted {
        // Each adapter copies Role::Tool results verbatim. A fallback history can
        // name an action using its host id, even if another provider chose that
        // same string as its call id. Bind by the host origin on the exact block.
        let origins: BTreeSet<_> = req
            .messages
            .iter()
            .filter(|m| m.role == Role::Tool)
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error: false,
                    load_action,
                    ..
                } if tool_use_id == &call && hash(content) == digest => Some(load_action.clone()),
                _ => None,
            })
            .collect();
        if origins.len() == 1 {
            receipts.insert(WireLoad {
                call,
                digest,
                action: origins.into_iter().next().flatten(),
            });
        }
    }
    receipts
}

pub(crate) fn delivered(db: &Db, ctx: &ToolContext, request: &str, results: BTreeSet<WireLoad>) {
    let Some(root) = ctx.activation_root_turn_id else {
        return;
    };
    for WireLoad {
        call,
        digest,
        action,
    } in results
    {
        let result = (|| -> Result<(), TraceError> {
            // A provider may reuse a tool-call id. Only a unique native result
            // with those exact bytes proves its origin. An old unobserved
            // action might match too. Missing a receipt costs investigation;
            // guessing would attribute another activation's material to this one.
            let mut stmt=db.conn().prepare("SELECT r.event_id,e.payload FROM tool_actions a
                LEFT JOIN experience_load_receipts r ON r.action_id=a.id
                LEFT JOIN events e ON e.id=r.event_id
                WHERE a.project_id=?1 AND a.agent_id=?2 AND a.tool='load_skill' AND a.request_id IS NOT NULL
                AND (?5 IS NULL OR a.id=?5)
                AND (a.tool_call_id=?3 OR a.id=?3) AND (r.result_digest=?4 OR r.event_id IS NULL) LIMIT 2")?;
            let matches = stmt
                .query_map(
                    params![ctx.project_id, ctx.agent_id, call, digest, action],
                    |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?)),
                )?
                .collect::<Result<Vec<_>, _>>()?;
            let [(Some(id), Some(header))] = matches.as_slice() else {
                return Ok(());
            };
            let load: Materialization = serde_json::from_str(header)?;
            if load.activation_root_turn_id != Some(root) || ctx.stage_run_id != load.stage_run_id {
                return Ok(());
            }
            db.append_event(&ctx.project_id,EventKind::System,json!({
                "kind":KIND,"phase":"delivered","materialization_id":id,"action_id":load.action_id,
                "activation_root_turn_id":root,"turn_id":ctx.trigger_turn_id,"request_id":request,
                "skill":load.skill,"skill_revision":load.skill_revision
            }),Some(&ctx.agent_id),ctx.stage_run_id.as_deref())?;
            Ok(())
        })();
        if result.is_err() {
            note_gap(ctx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn r05_only_paired_wire_results_can_carry_an_observation(anthropic in any::<bool>(),
            matching_tool in any::<bool>(), matching_id in any::<bool>(), ambiguous in any::<bool>(),
            text in ".{0,120}") {
            let name=if matching_tool {"load_skill"} else {"fs_read"};
            let result_id=if matching_id {"a"} else {"b"};
            let body=if anthropic {
                let mut calls=vec![json!({"type":"tool_use","id":"a","name":name})];
                if ambiguous {calls.push(json!({"type":"tool_use","id":"a","name":"other"}));}
                json!({"messages":[{"role":"assistant","content":calls},
                    {"role":"user","content":[{"type":"text","text":text},{"type":"tool_result","tool_use_id":result_id,"is_error":false,
                    "content":[{"type":"text","text":text}]}]}]})
            } else {
                let mut calls=vec![json!({"id":"a","function":{"name":name}})];
                if ambiguous {calls.push(json!({"id":"a","function":{"name":"other"}}));}
                json!({"messages":[{"role":"assistant","tool_calls":calls},
                    {"role":"tool","tool_call_id":result_id,"content":text},{"role":"user","content":text}]})
            };
            let expected=if matching_tool && matching_id && !ambiguous {
                BTreeSet::from([("a".into(),hash(&text))])
            } else {BTreeSet::new()};
            prop_assert_eq!(accepted_results(&body),expected);
        }
    }
}
