//! I11. Portable, passive evidence about one root at a fixed event watermark.
//! The graph DTO is suitable for the local UI only. In particular, its proof
//! labels, action keys and cursors can carry user data or a project path.
use super::{attempts, evidence};
use crate::{action_timing::ActionInterval, db::Db, diag, request_timing::RequestTiming, trace};
use rusqlite::named_params;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    hash::{BuildHasher, RandomState},
    path::Path,
    sync::LazyLock,
};

const LIMIT: u32 = 100;

#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SupportScope {
    pub project_alias: String,
    #[ts(type = "number")]
    pub generation: u64,
    #[ts(type = "number")]
    pub root_event: i64,
    #[ts(type = "number")]
    pub event_watermark: i64,
    pub state_read_at: String,
    pub event_count: usize,
    pub request_count: usize,
    pub page_limit: u32,
    pub event_page_limited: bool,
    pub request_page_limited: bool,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SupportPreview {
    pub ticket: String,
    pub gaps: Vec<String>,
    pub scope: SupportScope,
}

#[derive(Serialize)]
pub struct SupportBundle {
    format: &'static str,
    version: u8,
    application_version: &'static str,
    pub scope: SupportScope,
    status: String,
    event_time_precision: &'static str,
    events: Vec<BundleEvent>,
    relations: Vec<Relation>,
    requests: Vec<Attempt>,
    diagnostics: Vec<Diagnostic>,
    registered_tools: Option<usize>,
    route_dependent_tools: Option<usize>,
    omissions: BTreeSet<&'static str>,
}

#[derive(Serialize)]
struct BundleEvent {
    id: i64,
    turn: i64,
    kind: String,
    at: Option<String>,
    state: Option<String>,
    gap: Option<String>,
    action_alias: Option<usize>,
    checkpoint_attempt_alias: Option<usize>,
    intervals: Vec<ActionInterval>,
    material_omitted: Option<&'static str>,
}

#[derive(Serialize)]
struct Relation {
    from: i64,
    to: i64,
    relation: String,
}

#[derive(Serialize)]
struct Attempt {
    attempt_alias: usize,
    origin_event: Option<i64>,
    state: Option<String>,
    http_status: Option<u16>,
    failure_code: Option<String>,
    known_cost_mc: Option<i64>,
    cost_complete: bool,
    timing: Option<RequestTiming>,
}

#[derive(Serialize)]
struct Diagnostic {
    event: i64,
    class: &'static str,
    level: &'static str,
    elapsed_ms: u64,
    branch: Option<String>,
    code: Option<String>,
}

// I02/I11: key names alone cannot authorize arbitrary string values. Dropping
// an unfamiliar value costs one gap; copying it can disclose content or a key.
fn label(value: Option<String>, allowed: &[&str]) -> Option<String> {
    value.filter(|text| allowed.contains(&text.as_str()))
}
fn event_kind(kind: String) -> String {
    if matches!(kind.as_str(), "root" | "child" | "resume")
        || trace::SYSTEM_SUBKINDS.contains(&kind.as_str())
        || serde_json::from_value::<trace::EventKind>(serde_json::Value::String(kind.clone()))
            .is_ok()
    {
        kind
    } else {
        "unknown".into()
    }
}
fn timestamp(text: String) -> Option<String> {
    // Database event timestamps have SQLite's YYYY-MM-DD HH:MM:SS layout.
    (text.len() == 19
        && text.bytes().zip(b"dddd-dd-dd dd:dd:dd").all(|(b, t)| {
            if *t == b'd' {
                b.is_ascii_digit()
            } else {
                b == *t
            }
        }))
    .then_some(text)
}
const STATES: &[&str] = &[
    "ended",
    "stopped",
    "failed",
    "waiting",
    "unknown",
    "ok",
    "success",
    "succeeded",
    "error",
    "denied",
    "cancelled",
    "pending",
    "authorized",
    "executing",
    "completed",
    "reserved",
    "started",
    "returned",
    "settled",
    "interrupted",
    "abandoned",
    "not_sent",
    "outcome_unknown",
];
const GAPS: &[&str] = &[
    "missing_action",
    "missing_dispatch",
    "missing_spill",
    "invalid_chain",
    "discovery",
    "missing_parent",
    "unlinked",
    "legacy",
];

pub fn collect(
    db: &Db,
    project: &str,
    path: &Path,
    generation: u64,
    root: i64,
    water: i64,
    registry: Option<(usize, usize)>,
) -> Result<SupportBundle, String> {
    let graph = evidence::graph_with_timing(
        db,
        project,
        path,
        generation,
        &evidence::EvidenceQuery {
            event: root,
            water: Some(water),
            cursor: None,
            limit: Some(LIMIT),
        },
        false,
    )?;
    if graph.root != root {
        return Err("support scope requires an activation root".into());
    }
    let path_text = path.to_string_lossy();
    let ledger = attempts::list(
        db,
        project,
        &path_text,
        generation,
        &attempts::AttemptQuery {
            scope: attempts::AttemptScope::Activation { root, water },
            cursor: None,
            limit: Some(LIMIT),
        },
    )?;
    let status: String = db.conn().query_row(super::ROOTS,named_params!{
        ":project":project, ":water":water, ":before":root.saturating_add(1), ":floor":root-1,
        ":agent":None::<String>, ":stage":None::<String>, ":from":None::<String>, ":until":None::<String>,
        ":search":None::<String>, ":status":None::<String>, ":limit":1
    },|r|r.get(4)).map_err(|e|e.to_string())?;
    static ALIASES: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    let scope = SupportScope {
        project_alias: format!("project-{:016x}", ALIASES.hash_one(path)),
        generation,
        root_event: root,
        event_watermark: water,
        state_read_at: ledger.read_at,
        event_count: graph.nodes.len(),
        request_count: ledger.attempts.len(),
        page_limit: LIMIT,
        event_page_limited: graph.partial.is_some(),
        request_page_limited: ledger.next.is_some(),
    };
    let mut omissions = BTreeSet::from([
        "content_and_credentials_excluded",
        "reference_files_not_opened",
        "unattributed_history_not_collected",
        "capability_manifests_not_loaded",
        "diagnostics_recent_linked_only",
    ]);
    if scope.event_page_limited {
        omissions.insert("event_page_limit");
    }
    if scope.request_page_limited {
        omissions.insert("request_page_limit");
    }
    if !graph.partial_actions.is_empty() {
        omissions.insert("action_receipts_limited");
    }
    if !graph.boundary.is_empty() {
        omissions.insert("relation_endpoint_outside_page");
    }
    if registry.is_none() {
        omissions.insert("registry_unavailable");
    }
    if graph.nodes.iter().any(|n| {
        n.action
            .as_ref()
            .is_some_and(|a| graph.action_timings.get(a).is_none_or(Vec::is_empty))
    }) {
        omissions.insert("action_intervals_unmeasured");
    }
    let request_aliases: BTreeMap<_, _> = ledger
        .attempts
        .iter()
        .enumerate()
        .map(|(i, a)| (a.request.as_str(), i + 1))
        .collect();
    let mut actions = BTreeMap::new();
    let mut spans = graph.action_timings;
    let mut events = vec![];
    for node in graph.nodes {
        let next = actions.len() + 1;
        let alias = node
            .action
            .as_ref()
            .map(|a| *actions.entry(a.clone()).or_insert(next));
        let intervals = node
            .action
            .as_ref()
            .and_then(|a| spans.remove(a))
            .unwrap_or_default();
        let gap = node
            .gap
            .map(|g| label(Some(g), GAPS).unwrap_or_else(|| "unknown".into()));
        if gap.is_some() {
            omissions.insert("event_gaps");
        }
        let (spilled, clipped, witness): (bool,bool,Option<String>) = db.conn().query_row(
            "SELECT json_type(payload,'$.spilled') IS NOT NULL, json_type(payload,'$.truncated_payload') IS NOT NULL, json_extract(execution_facts,'$.ledger')
             FROM events WHERE project_id=?1 AND id=?2",
            rusqlite::params![project,node.id],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
        ).map_err(|e|e.to_string())?;
        let material_omitted = if spilled {
            Some("spill_content_not_loaded")
        } else if clipped {
            Some("material_truncated")
        } else {
            None
        };
        if let Some(reason) = material_omitted {
            omissions.insert(reason);
        }
        let kind = event_kind(node.kind);
        if kind == "unknown" {
            omissions.insert("unrecognized_event_kind");
        }
        let checkpoint_attempt_alias = match witness
            .as_deref()
            .and_then(|id| request_aliases.get(id).map(|alias| (id, *alias)))
        {
            Some((id, alias))
                if kind == "model_request_checkpoint"
                    && attempts::checkpoint_attempt(db, project, node.id, id)
                        .map_err(|e| e.to_string())?
                        .is_some() =>
            {
                Some(alias)
            }
            _ => None,
        };
        events.push(BundleEvent {
            id: node.id,
            turn: node.turn,
            kind,
            at: timestamp(node.at),
            state: label(node.status, STATES),
            gap,
            action_alias: alias,
            checkpoint_attempt_alias,
            intervals,
            material_omitted,
        });
    }
    let ids: HashSet<_> = events.iter().map(|n| n.id).collect();
    let relations = graph
        .edges
        .into_iter()
        .map(|e| Relation {
            from: e.from,
            to: e.to,
            relation: e.relation,
        })
        .collect();
    let requests: Vec<_> = ledger
        .attempts
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            let mut timing = a.timing;
            if let Some(t) = &mut timing {
                t.end_state = label(t.end_state.take(), STATES);
            }
            if timing.as_ref().and_then(|t| t.elapsed_ms).is_none() {
                omissions.insert("request_duration_unknown");
            }
            if !a.cost_known && a.state.as_deref() != Some("not_sent") {
                omissions.insert("request_cost_unknown");
            }
            if a.origin_event.is_some_and(|id| !ids.contains(&id)) {
                omissions.insert("relation_endpoint_outside_page");
            }
            Attempt {
                attempt_alias: i + 1,
                origin_event: a.origin_event,
                state: label(a.state.clone(), STATES),
                http_status: a.http_status,
                failure_code: label(
                    a.error_code,
                    &[
                        "quota",
                        "configuration",
                        "invalid_response",
                        "authentication",
                        "rate_limited",
                        "provider_unavailable",
                        "request_rejected",
                        "transport",
                        "missing_credential",
                        "credential_store",
                        "budget_unavailable",
                        "interrupted",
                        "deadline",
                        "provider_error",
                    ],
                ),
                known_cost_mc: (a.cost_known
                    || a.booked_mc != 0
                    || a.state.as_deref() == Some("not_sent"))
                .then_some(a.booked_mc),
                cost_complete: a.cost_known || a.state.as_deref() == Some("not_sent"),
                timing,
            }
        })
        .collect();
    if events
        .iter()
        .filter(|e| {
            matches!(
                e.kind.as_str(),
                "request_envelope" | "model_request_checkpoint"
            )
        })
        .any(|e| {
            e.checkpoint_attempt_alias.is_none()
                && !requests.iter().any(|a| a.origin_event == Some(e.id))
        })
    {
        omissions.insert("request_link_not_in_page");
    }
    if requests.is_empty() {
        omissions.extend([
            "no_attributed_request",
            "request_duration_unknown",
            "request_cost_unknown",
        ]);
    }
    let diagnostics = linked_diagnostics(project, &path_text, generation, &ids, &mut omissions);
    Ok(SupportBundle {
        format: "hexagon-support-bundle",
        version: 1,
        application_version: env!("CARGO_PKG_VERSION"),
        scope,
        status: label(Some(status), STATES).unwrap_or_else(|| "unknown".into()),
        event_time_precision: "seconds",
        events,
        relations,
        requests,
        diagnostics,
        registered_tools: registry.map(|r| r.0),
        route_dependent_tools: registry.map(|r| r.1),
        omissions,
    })
}

fn linked_diagnostics(
    project: &str,
    path_text: &str,
    generation: u64,
    ids: &HashSet<i64>,
    omissions: &mut BTreeSet<&'static str>,
) -> Vec<Diagnostic> {
    let mut diagnostics = vec![];
    match diag::support_diagnostics(project, path_text, generation) {
        Err(diag::ReadError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            omissions.insert("diagnostics_unreadable");
        }
        Ok(log) => {
            if log.truncated || log.dropped_lines > 0 {
                omissions.insert("diagnostics_partial");
            }
            for r in log.records {
                if r.project_generation != Some(generation)
                    || r.project_root.as_deref() != Some(path_text)
                    || r.project.as_deref() != Some(project)
                {
                    continue;
                }
                if !r.is_from_current_host() {
                    omissions.insert("diagnostic_origin_unverified");
                    continue;
                }
                let event = match r.reference {
                    Some(
                        diag::DiagReference::Event(e)
                        | diag::DiagReference::Action {
                            event_id: Some(e), ..
                        },
                    ) if ids.contains(&e) => e,
                    _ => continue,
                };
                let class = match r.class.as_str() {
                    diag::CLASS_JUDGE => "judge",
                    diag::CLASS_REJECT => "reject",
                    diag::CLASS_SLOT => "slot",
                    _ => continue,
                };
                let level = match r.level.as_str() {
                    "warn" => "warn",
                    "debug" => "debug",
                    _ => continue,
                };
                diagnostics.push(Diagnostic {
                    event,
                    class,
                    level,
                    elapsed_ms: r.ms,
                    branch: label(
                        Some(r.branch),
                        &["permission", "execute_judgment", "pm_route", "resolve_slot"],
                    ),
                    code: label(
                        Some(r.code),
                        &[
                            "builtin_deny",
                            "allowed",
                            "denied",
                            "unknown",
                            "interrupted_shutdown",
                        ],
                    ),
                });
            }
        }
    }
    if diagnostics.is_empty() {
        omissions.insert("no_linked_diagnostic_in_recent_window");
    }
    diagnostics
}

impl SupportBundle {
    pub fn preview(&self, ticket: String) -> SupportPreview {
        let gaps = self
            .omissions
            .iter()
            .filter(|v| {
                !matches!(
                    **v,
                    "content_and_credentials_excluded"
                        | "reference_files_not_opened"
                        | "unattributed_history_not_collected"
                        | "capability_manifests_not_loaded"
                        | "diagnostics_recent_linked_only"
                )
            })
            .map(|v| v.to_string())
            .collect();
        SupportPreview {
            scope: self.scope.clone(),
            ticket,
            gaps,
        }
    }

    pub fn stage(&self, dest: &Path) -> std::io::Result<tempfile::NamedTempFile> {
        if dest
            .extension()
            .and_then(|e| e.to_str())
            .is_none_or(|e| !e.eq_ignore_ascii_case("json"))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "JSON destination required",
            ));
        }
        trace::stage_export(dest, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn support_tokens_are_closed_for_arbitrary_strings(s in ".{0,256}") {
            let state=label(Some(s.clone()),STATES);
            prop_assert!(state.as_deref().is_none_or(|v|STATES.contains(&v)));
            let kind=event_kind(s.clone());
            prop_assert!(kind=="unknown" || matches!(kind.as_str(),"root"|"resume"|"child")
                || trace::SYSTEM_SUBKINDS.contains(&kind.as_str())
                || serde_json::from_value::<trace::EventKind>(serde_json::Value::String(kind)).is_ok());
        }
    }
}
