//! Runtime inspection I13 / reliability D05. Reuse I09's process exit between the
//! local effect and its return. Run from the repository root with cached dependencies:
//! `cargo test --offline -p hexagon-core --test action_timing unknown_action_replay:: -- --show-output`.
//! One durable line per invocation names its actual action. A visible receipt
//! proves that invocation; an unavailable receipt leaves it unknown. Only an
//! accepted new attempt may add a second line. This exercises core inspection
//! and recovery on temporary projects, without a provider, remote tool or UI.

use super::*;
use hexagon_core::{
    api::ReconcileVerdict,
    tools::Reconciliation,
    trace::execution::{
        evidence::{EvidenceDetail, EvidencePage},
        ExecutionFilter, ExecutionListRequest,
    },
};
use std::io::Write;

pub(super) const EXIT_PATH: &str = "HEXAGON_I09_EXIT_PATH";
// I13 uses a registered local-write shape so project permission rules apply.
// The evaluation registry replaces the builtin with the counter in both processes.
const TOOL: &str = "fs_write";
const GENERATION: u64 = 4;
const INCONCLUSIVE: &str = "counter receipt unavailable";

#[derive(Default)]
pub(super) struct Counter {
    receipt_visible: bool,
    receipt_queries: Arc<AtomicUsize>,
}
impl Tool for Counter {
    fn name(&self) -> &str {
        TOOL
    }
    fn description(&self) -> &str {
        "Record a synthetic occurrence"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn risk(&self) -> RiskClass {
        RiskClass::WriteLocal
    }
    fn exec(&self, _: &Db, _: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(ctx.repo_root.join("effects.txt"))?;
        writeln!(
            f,
            "{}",
            ctx.action_key
                .as_deref()
                .expect("persisted execution identity")
        )?;
        f.sync_all()?;
        if std::env::var_os(EXIT_PATH).is_some() {
            std::process::exit(73);
        }
        Ok(json!({"observed":true}))
    }
    fn supports_reconcile(&self) -> bool {
        true
    }
    fn reconcile(
        &self,
        _: &Db,
        _: &Value,
        ctx: &ToolContext,
        id: &str,
    ) -> Result<Reconciliation, ToolError> {
        self.receipt_queries.fetch_add(1, Ordering::SeqCst);
        if self.receipt_visible && effects(&ctx.repo_root).iter().any(|effect| effect == id) {
            Ok(Reconciliation::Succeeded {
                output: json!({"receipt":id}),
                evidence: format!("counter receipt for {id}"),
            })
        } else {
            Ok(Reconciliation::Unresolved {
                evidence: INCONCLUSIVE.into(),
            })
        }
    }
}

pub(super) fn effects(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path.join("effects.txt"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

pub(super) fn exit_after_effect(path: &Path) -> ! {
    let wb = Workbench::open_evaluation_host(path).unwrap();
    let db = &wb.db;
    db.conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('worker','p1','QA')",
            [],
        )
        .unwrap();
    let root = db
        .append_event(
            "p1",
            EventKind::TurnStarted,
            json!({}),
            Some("worker"),
            None,
        )
        .unwrap();
    let req = db
        .append_event(
            "p1",
            EventKind::System,
            json!({"kind":"request_envelope","turn_id":root}),
            Some("worker"),
            None,
        )
        .unwrap();
    wb.registry.register(Counter::default());
    wb.registry
        .call_with_seq(
            db,
            &ToolContext::for_agent(db, path, "worker"),
            TOOL,
            json!({"path":"effects.txt"}),
            Some(&json!([req, "exit"]).to_string()),
        )
        .unwrap();
    panic!("fixture did not exit");
}

pub(super) fn interrupted_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "reopening_after_effect_preserves_open_execution_and_new_attempt",
        ])
        .env(EXIT_PATH, dir.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    dir
}

struct Interrupted {
    receipt_queries: Arc<AtomicUsize>,
    wb: Workbench,
    _project: tempfile::TempDir,
    root: i64,
    request: i64,
    call: i64,
    discovery: i64,
    old: String,
}

fn query(event: i64) -> EvidenceQuery {
    EvidenceQuery {
        event,
        water: None,
        cursor: None,
        limit: None,
    }
}

fn field(detail: &EvidenceDetail, key: &str, expected: &str) -> bool {
    detail
        .fields
        .iter()
        .any(|f| f.name == key && f.value == expected)
}

impl Interrupted {
    fn open(receipt_visible: bool) -> Self {
        let dir = interrupted_project();
        let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
        let receipt_queries = Arc::new(AtomicUsize::new(0));
        wb.registry.register(Counter {
            receipt_visible,
            receipt_queries: receipt_queries.clone(),
        });
        let list = api::execution_list(
            &wb.db,
            "p1",
            dir.path().to_str().unwrap(),
            GENERATION,
            &Default::default(),
        )
        .unwrap();
        let [row] = list.rows.as_slice() else {
            panic!("expected one interrupted activation")
        };
        let root = row.root_turn_id;
        let page =
            api::execution_graph(&wb.db, "p1", dir.path(), GENERATION, &query(root)).unwrap();
        let call = page.nodes.iter().find(|n| n.kind == "tool_called").unwrap();
        let old = call.action.clone().unwrap();
        assert_eq!(effects(dir.path()), [old.as_str()]);
        let discovery = page
            .nodes
            .iter()
            .find(|n| {
                n.kind == "tool_result"
                    && n.gap.as_deref() == Some("discovery")
                    && n.action.as_ref() == Some(&old)
            })
            .unwrap();
        assert_eq!(discovery.status.as_deref(), Some("unknown"));
        let request = page
            .nodes
            .iter()
            .find(|n| n.kind == "request_envelope")
            .unwrap()
            .id;
        Self {
            receipt_queries,
            wb,
            _project: dir,
            root,
            request,
            call: call.id,
            discovery: discovery.id,
            old,
        }
    }

    fn graph(&self) -> EvidencePage {
        api::execution_graph(
            &self.wb.db,
            "p1",
            &self.wb.repo_root,
            GENERATION,
            &query(self.root),
        )
        .unwrap()
    }

    fn detail(&self, event: i64, water: i64) -> EvidenceDetail {
        api::execution_node(
            &self.wb.db,
            "p1",
            &self.wb.repo_root,
            self.root,
            event,
            water,
        )
        .unwrap()
    }

    fn action_count(&self) -> i64 {
        self.wb
            .db
            .conn()
            .query_row(
                "SELECT count(*) FROM tool_actions WHERE project_id='p1'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn replay_original(&self) -> Result<CallOutcome, ToolError> {
        self.wb.registry.call_with_seq(
            &self.wb.db,
            &ToolContext::for_agent(&self.wb.db, &self.wb.repo_root, "worker"),
            TOOL,
            json!({"path":"effects.txt"}),
            Some(&json!([self.request, "exit"]).to_string()),
        )
    }

    // Search on the overview returns activation roots. The graph and waterfall
    // list consume event instances; check each identity on both core read surfaces.
    fn inspect(&self, current: &str, expected_effects: &[&str]) {
        let wb = &self.wb;
        let writes = wb.db.conn().total_changes();
        let initial = self.graph();
        for _ in 0..2 {
            for id in expected_effects {
                let list = api::execution_list(
                    &wb.db,
                    "p1",
                    wb.repo_root.to_str().unwrap(),
                    GENERATION,
                    &ExecutionListRequest {
                        filter: ExecutionFilter {
                            search: Some(id.to_string()),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
                assert_eq!(
                    list.rows.iter().map(|r| r.root_turn_id).collect::<Vec<_>>(),
                    [self.root]
                );
            }
            let page = self.graph();
            assert_eq!(page.water, initial.water);
            let discovery = page.nodes.iter().find(|n| n.id == self.discovery).unwrap();
            assert_eq!(discovery.kind, "tool_result");
            assert_eq!(discovery.action.as_deref(), Some(self.old.as_str()));
            assert_eq!(discovery.status.as_deref(), Some("unknown"));
            assert_eq!(discovery.gap.as_deref(), Some("discovery"));
            let old = self.detail(self.discovery, page.water);
            assert!(field(&old, "state", "unknown"));
            assert_eq!(old.action.as_deref(), Some(self.old.as_str()));
            assert_eq!(old.current_state.as_deref(), Some(current));
            assert!(old.related_events.contains(&self.call));
            assert_eq!(effects(&wb.repo_root), expected_effects);
        }
        assert_eq!(self.graph().water, initial.water);
        assert_eq!(
            wb.db.conn().total_changes(),
            writes,
            "inspection wrote to SQLite"
        );
    }
}

#[test]
fn proven_receipt_preserves_interruption_and_original_invocation() {
    let s = Interrupted::open(true);
    let old = s.old.as_str();
    s.inspect("unknown", &[old]);
    assert!(matches!(s.replay_original(), Err(ToolError::OutcomeUnknown(id)) if id == old));
    for (count, reason) in [(1, "receipt_confirms_effect"), (2, "already_settled")] {
        let report = s.wb.reconcile_tool_action_report(old).unwrap();
        assert_eq!(
            (report.verdict, report.reason.as_str()),
            (ReconcileVerdict::ProvenSucceeded, reason)
        );
        assert_eq!(report.action_id, old);
        assert_eq!(report.check_count, count);
        s.inspect("succeeded", &[old]);
        assert_eq!(s.receipt_queries.load(Ordering::SeqCst), 1);
    }
    assert!(matches!(s.replay_original(), Ok(CallOutcome::Done(v)) if v == json!({"receipt":old})));
    let page = s.graph();
    let results: Vec<_> = page
        .nodes
        .iter()
        .filter(|n| n.kind == "tool_result" && n.action.as_deref() == Some(old))
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].id, s.discovery);
    let verified = results[1];
    assert_eq!(verified.status.as_deref(), Some("succeeded"));
    let evidence = format!("counter receipt for {old}");
    assert!(field(
        &s.detail(verified.id, page.water),
        "reconciliation_evidence",
        &evidence
    ));
    assert!(page
        .edges
        .iter()
        .any(|e| e.from == s.call && e.to == verified.id && e.relation == "action"));
    assert_eq!(
        page.nodes
            .iter()
            .filter(|n| n.kind == "tool_called")
            .count(),
        1
    );
    assert!(s.wb.retry_tool_action(old, "already proven", true).is_err());
    assert_eq!(s.action_count(), 1);
    assert_eq!(effects(&s.wb.repo_root), [old]);
    println!("root {}: original {old} discovery #{} unknown, check #{} proved the original receipt, effects=1", s.root, s.discovery, verified.id);
}

#[test]
fn explicit_attempt_links_two_actions_after_inconclusive_checks() {
    let s = Interrupted::open(false);
    let old = s.old.as_str();
    s.inspect("unknown", &[old]);
    for count in 1..=2 {
        let report = s.wb.reconcile_tool_action_report(old).unwrap();
        assert_eq!(report.verdict, ReconcileVerdict::StillUnknown);
        assert_eq!(report.reason, "evidence_inconclusive");
        assert_eq!(report.action_id, old);
        assert_eq!(report.check_count, count);
        assert!(matches!(s.replay_original(), Err(ToolError::OutcomeUnknown(id)) if id == old));
        s.inspect("unknown", &[old]);
    }
    assert!(s.wb.retry_tool_action(old, "repeat", false).is_err());
    assert!(s.wb.retry_tool_action(old, "", true).is_err());
    assert_eq!(s.action_count(), 1);
    let before = s.graph();
    assert_eq!(effects(&s.wb.repo_root), [old]);
    assert_eq!(
        before
            .nodes
            .iter()
            .filter(|n| n.kind == "tool_called")
            .count(),
        1
    );
    let checks: Vec<_> = before
        .nodes
        .iter()
        .filter(|n| n.kind == "tool_result" && n.id != s.discovery)
        .collect();
    assert_eq!(checks.len(), 2);
    for check in &checks {
        let d = s.detail(check.id, before.water);
        assert_eq!(d.action.as_deref(), Some(old));
        assert!(
            field(&d, "state", "unknown") && field(&d, "reconciliation_evidence", INCONCLUSIVE)
        );
    }
    for _ in 0..2 {
        assert!(
            matches!(s.wb.retry_tool_action(old, "accept possible duplicate", true).unwrap(),
            CallOutcome::Done(v) if v == json!({"observed":true}))
        );
    }
    assert_eq!(
        s.wb.reconcile_tool_action_report(old).unwrap().verdict,
        ReconcileVerdict::AlreadyResolved
    );
    let page = s.graph();
    let calls: Vec<_> = page
        .nodes
        .iter()
        .filter(|n| n.kind == "tool_called")
        .collect();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|n| n.tool.as_deref() == Some(TOOL)));
    assert_eq!(calls[0].id, s.call);
    let new = calls[1].action.as_deref().unwrap();
    assert_ne!(old, new);
    assert_eq!(s.action_count(), 2);
    s.inspect("unknown", &[old, new]);
    let link = page
        .edges
        .iter()
        .find(|e| e.to == calls[1].id && e.relation == "new_attempt")
        .unwrap();
    let d = s.detail(link.from, page.water);
    assert_eq!(d.action.as_deref(), Some(old));
    assert!(field(&d, "resolution", "new_attempt") && field(&d, "next_action_id", new));
    let results =
        s.wb.db
            .events("p1", Some(&[EventKind::ToolResult]))
            .unwrap();
    assert_eq!(
        results
            .iter()
            .filter(|e| e.payload["resolution"] == "new_attempt")
            .count(),
        1
    );
    let decision = results.iter().find(|e| e.id == link.from).unwrap();
    assert_eq!(decision.payload["actor"], "owner");
    assert_eq!(decision.payload["reason"], "accept possible duplicate");
    assert!(results
        .iter()
        .filter(|e| e.payload["action_id"] == old)
        .all(|e| e.payload["state"] == "unknown" && e.payload["ok"] != true));
    let success = results
        .iter()
        .find(|e| e.payload["action_id"] == new && e.payload["ok"] == true)
        .unwrap();
    assert_eq!(
        s.detail(success.id, page.water).current_state.as_deref(),
        Some("succeeded")
    );
    assert!(page
        .edges
        .iter()
        .any(|e| e.from == calls[1].id && e.to == success.id && e.relation == "action"));
    assert!(matches!(s.replay_original(), Err(ToolError::OutcomeUnknown(id)) if id == old));
    assert_eq!(effects(&s.wb.repo_root), [old, new]);
    // Read the pre-attempt watermark again after the new effect has settled.
    // Every later event remains outside those pages even for the same tool.
    assert_pages(&s, &before);
    assert_pages(&s, &page);
    assert!(api::execution_node(
        &s.wb.db,
        "p1",
        &s.wb.repo_root,
        s.root,
        success.id,
        before.water
    )
    .is_err());
    assert_eq!(effects(&s.wb.repo_root), [old, new]);
    println!("root {}: original {old} unknown, checks #{} and #{} inconclusive, link #{} to {new}, succeeded #{}; effects=2", s.root, checks[0].id, checks[1].id, link.from, success.id);
}

#[test]
fn explicit_attempt_obeys_current_permission_after_reopen() {
    let s = Interrupted::open(true);
    let old = s.old.as_str();
    s.wb.db.conn().execute("INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES ('revoke','p1',?1,'exact:effects.txt','deny','project')", [TOOL]).unwrap();
    assert_eq!(
        s.wb.reconcile_tool_action_report(old).unwrap().reason,
        "permission_revoked"
    );
    for _ in 0..2 {
        assert!(matches!(
            s.wb.retry_tool_action(old, "owner accepts duplicate risk", true)
                .unwrap(),
            CallOutcome::Denied(_)
        ));
    }
    let page = s.graph();
    let denied = page
        .nodes
        .iter()
        .find(|n| n.kind == "permission_denied")
        .unwrap();
    assert_ne!(denied.action.as_deref().unwrap(), old);
    assert!(field(
        &s.detail(denied.id, page.water),
        "layer",
        "project_deny"
    ));
    assert_eq!(s.action_count(), 2);
    assert_eq!(
        s.detail(denied.id, page.water).current_state.as_deref(),
        Some("denied")
    );
    s.inspect("unknown", &[old]);
    assert_eq!(
        s.receipt_queries.load(Ordering::SeqCst),
        0,
        "revoked receipt query reached the tool"
    );
}

// Walk one node at a time so the link event, its successor, and all other
// edge endpoints are on separate pages. Compare the entire frozen projection.
fn assert_pages(s: &Interrupted, expected: &EvidencePage) {
    assert!(expected.next.is_none());
    let mut query = EvidenceQuery {
        water: Some(expected.water),
        limit: Some(1),
        ..query(s.root)
    };
    let mut edges = Vec::new();
    for (i, node) in expected.nodes.iter().enumerate() {
        let page =
            api::execution_graph(&s.wb.db, "p1", &s.wb.repo_root, GENERATION, &query).unwrap();
        assert_eq!((page.root, page.water), (s.root, expected.water));
        let [actual] = page.nodes.as_slice() else {
            panic!("one event per page")
        };
        assert_eq!(json!(actual), json!(node));
        for e in page.edges {
            assert_eq!(e.to, node.id);
            assert!(page.boundary.contains(&e.from));
            edges.push(json!(e));
        }
        assert_eq!(page.next.is_none(), i + 1 == expected.nodes.len());
        query.cursor = page.next;
    }
    assert_eq!(json!(edges), json!(expected.edges));
}

#[test]
fn cursors_require_their_project_and_opening_with_colliding_event_numbers() {
    let a = Interrupted::open(false);
    let b = Interrupted::open(true);
    // Both projects use the production single-project key p1 and overlapping local IDs.
    assert_eq!((a.root, a.discovery), (b.root, b.discovery));
    let add_root = |s: &Interrupted| {
        s.wb.db
            .append_event(
                "p1",
                EventKind::TurnStarted,
                json!({}),
                Some("worker"),
                None,
            )
            .unwrap()
    };
    let other_root = add_root(&a);
    assert_eq!(other_root, add_root(&b));
    let list = |s: &Interrupted, gen, req: &ExecutionListRequest| {
        api::execution_list(&s.wb.db, "p1", s.wb.repo_root.to_str().unwrap(), gen, req)
    };
    let graph = |s: &Interrupted, gen, q: &EvidenceQuery| {
        api::execution_graph(&s.wb.db, "p1", &s.wb.repo_root, gen, q)
    };
    let first = list(
        &a,
        GENERATION,
        &ExecutionListRequest {
            limit: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(first.rows[0].root_turn_id, other_root);
    let next = ExecutionListRequest {
        cursor: Some(first.next_cursor.unwrap()),
        limit: Some(1),
        ..Default::default()
    };
    let second = list(&a, GENERATION, &next).unwrap();
    assert_eq!(second.rows[0].root_turn_id, a.root);
    assert!(second.next_cursor.is_none());
    assert!(list(&b, GENERATION, &next).is_err());
    assert!(list(&a, GENERATION + 1, &next).is_err());
    let first = graph(
        &a,
        GENERATION,
        &EvidenceQuery {
            limit: Some(1),
            ..query(a.root)
        },
    )
    .unwrap();
    let next = EvidenceQuery {
        cursor: Some(first.next.unwrap()),
        water: Some(first.water),
        limit: Some(1),
        ..query(a.root)
    };
    assert_eq!(graph(&a, GENERATION, &next).unwrap().nodes[0].id, a.request);
    assert!(graph(&b, GENERATION, &next).is_err());
    assert!(graph(&a, GENERATION + 1, &next).is_err());
    assert!(api::execution_node(
        &a.wb.db,
        "p1",
        &a.wb.repo_root,
        other_root,
        a.discovery,
        first.water
    )
    .is_err());
    assert!(api::execution_node(
        &a.wb.db,
        "another-project",
        &a.wb.repo_root,
        a.root,
        a.discovery,
        first.water
    )
    .is_err());

    // Core details are scoped by the selected database, project, root and water.
    // Generation is supplied by the shell on cursor-bearing reads.
    assert_eq!(
        b.wb.reconcile_tool_action_report(&b.old).unwrap().verdict,
        ReconcileVerdict::ProvenSucceeded
    );
    b.inspect("succeeded", &[&b.old]);
    a.inspect("unknown", &[&a.old]);
}
