//! Runtime inspection I12. Run both dispatch paths and the legacy control with
//! `cargo test --offline -p hexagon-core --test request_attempt_links request_replay:: -- --show-output`.
//! Only the I05 scripted turn runs here, with a read-only file search in a temporary
//! project. It does not exercise image generation, live providers or process crashes.
//! Retry delays belong to the turn kernel; no expectation uses a timestamp or duration.
use super::{fixture_host, run_retry_turn};
use hexagon_core::{
    api::{self, Workbench},
    provider::{ContentBlock, ScriptedProvider, Usage},
    trace::{
        execution::{
            attempts::{AttemptQuery, AttemptScope, RequestAttempt},
            evidence::{EvidencePage, EvidenceQuery},
            ExecutionSummary,
        },
        EventKind,
    },
    turn::{text_response, tool_response},
    usage,
};
use serde_json::json;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

fn replay_host(path: &Path) -> Workbench {
    struct Frozen(Instant);
    impl hexagon_core::stallwatch::StallClock for Frozen {
        fn now(&self) -> Instant {
            self.0
        }
    }
    let mut wb = fixture_host(path);
    wb.stall_clock = Arc::new(Frozen(Instant::now()));
    wb.wait_policy.budget = Duration::ZERO;
    wb
}

fn run_view(wb: &Workbench) -> (ExecutionSummary, EvidencePage) {
    let list = api::execution_list(
        &wb.db,
        "p1",
        wb.repo_root.to_str().unwrap(),
        1,
        &Default::default(),
    )
    .unwrap();
    let [run] = list
        .rows
        .try_into()
        .expect("one activation, including after recovery");
    let graph = api::execution_graph(
        &wb.db,
        "p1",
        &wb.repo_root,
        1,
        &EvidenceQuery {
            event: run.root_turn_id,
            water: Some(list.watermark),
            cursor: None,
            limit: None,
        },
    )
    .unwrap();
    assert!(graph.next.is_none(), "fixture must fit on one graph page");
    (run, graph)
}

fn attempts(wb: &Workbench, scope: AttemptScope) -> Vec<RequestAttempt> {
    let page = api::request_attempts(
        &wb.db,
        "p1",
        wb.repo_root.to_str().unwrap(),
        1,
        &AttemptQuery {
            scope,
            cursor: None,
            limit: None,
        },
    )
    .unwrap();
    assert!(page.next.is_none(), "fixture must fit on one attempt page");
    page.attempts
}

fn activation(graph: &EvidencePage) -> AttemptScope {
    AttemptScope::Activation {
        root: graph.root,
        water: graph.water,
    }
}

fn node(graph: &EvidencePage, kind: &str) -> i64 {
    let nodes: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == kind)
        .map(|n| n.id)
        .collect();
    let [id] = nodes[..] else {
        panic!("expected one {kind} node, found {nodes:?}")
    };
    id
}

fn edge(graph: &EvidencePage, from: i64, to: i64, relation: &str) {
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.from == from && e.to == to && e.relation == relation),
        "missing {relation} edge {from} -> {to}"
    );
}

#[test]
fn transient_failures_share_one_envelope_and_reconcile_to_usage() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = replay_host(dir.path());
    run_retry_turn(&mut wb, 0, false);
    let (run, graph) = run_view(&wb);
    let rows = attempts(&wb, activation(&graph));
    let [lost, partial, success, final_reply] = &rows[..] else {
        panic!("two failures, tool reply and final reply must each have a receipt")
    };
    let envelope = success.origin_event.expect("tool-producing envelope");
    let envelope_rows = attempts(&wb, AttemptScope::Event { event: envelope });
    let ids = |rows: &[RequestAttempt]| rows.iter().map(|r| r.request.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(&envelope_rows),
        ids(&rows[..3]),
        "exactly the first three sends belong to the tool-producing envelope"
    );
    assert_eq!(
        rows.iter()
            .map(|r| &r.request)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        4,
        "each send needs its own receipt identity"
    );
    assert_eq!(lost.origin_event, Some(envelope));
    assert_eq!(partial.origin_event, Some(envelope));
    assert_ne!(
        final_reply.origin_event.expect("follow-up envelope"),
        envelope
    );
    let tool = node(&graph, "tool_called");
    edge(&graph, envelope, tool, "request");
    let detail =
        api::execution_node(&wb.db, "p1", &wb.repo_root, graph.root, tool, graph.water).unwrap();
    assert_eq!(
        detail.current_state.as_deref(),
        Some("succeeded"),
        "the scripted file search must actually succeed"
    );
    let retries: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "provider_retry")
        .collect();
    assert_eq!(retries.len(), 2);
    for (retry, failed) in retries.iter().zip([lost, partial]) {
        edge(&graph, envelope, retry.id, "request");
        let linked = attempts(&wb, AttemptScope::Event { event: retry.id });
        let [receipt] = &linked[..] else {
            panic!("retry must identify one failed send")
        };
        assert_eq!(receipt.request, failed.request);
    }
    assert_eq!(
        rows.iter()
            .map(|r| (r.state.as_deref(), r.booked_mc, r.cost_known))
            .collect::<Vec<_>>(),
        [
            (Some("failed"), 0, false),
            (Some("failed"), 100, false),
            (Some("succeeded"), 300, true),
            (Some("succeeded"), 300, true)
        ]
    );
    assert_eq!(
        (partial.input_tokens, partial.output_tokens),
        (Some(1000), None)
    );
    let usage = usage::project_summary(&wb.db, "p1").unwrap();
    assert_eq!(usage.rows.iter().map(|r| r.calls).sum::<i64>(), 4);
    assert_eq!(
        (usage.total.spent_mc, usage.total.unknown_requests),
        (700, 2)
    );
    assert_eq!(run.known_cost_mc, Some(usage.total.spent_mc));
    assert_eq!(i64::from(run.unknown_costs), usage.total.unknown_requests);
    for row in &rows {
        println!(
            "{} envelope={:?} state={} booked_mc={} cost_known={}",
            row.request,
            row.origin_event,
            row.state.as_deref().unwrap(),
            row.booked_mc,
            row.cost_known
        );
    }
    println!(
        "activation={} sends={} booked_mc={} unknown_costs={}",
        graph.root,
        rows.len(),
        usage.total.spent_mc,
        run.unknown_costs
    );
}

#[test]
fn terminal_failure_resumes_its_saved_call_and_keeps_the_original_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = replay_host(dir.path());
    // Exhaust the script after a harmless tool has finished. Restarting the
    // instruction would omit its result and replay the wrong model request.
    // I12 review: fs_find honors the developer's global Git ignores. A
    // global *.txt used to hide this marker and falsely fail a valid resume.
    std::fs::write(dir.path().join(".ignore"), "!/fixture-note.txt\n").unwrap();
    std::fs::write(dir.path().join("fixture-note.txt"), "synthetic").unwrap();
    let tool = tool_response(vec![("find-1", "fs_find", json!({"pattern":"*.txt"}))]);
    let first = Arc::new(ScriptedProvider::new(vec![tool]));
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Find text files").is_err());
    let (failed, before) = run_view(&wb);
    assert_eq!(failed.status, "failed");
    let card = failed
        .question_id
        .as_deref()
        .expect("recovery item on failed activation");
    let recovery = api::model_request_recovery(&wb.db, "p1", card).unwrap();
    assert_eq!(recovery.state, "failed");
    let receipts = attempts(&wb, activation(&before));
    let [tool_send, failure] = &receipts[..] else {
        panic!("tool and terminal failure need separate receipts")
    };
    assert_eq!(tool_send.state.as_deref(), Some("succeeded"));
    assert_eq!(failure.state.as_deref(), Some("failed"));
    assert!(!failure.cost_known);
    let [entry] = &recovery.history[..] else {
        panic!("one terminal failure must be recorded")
    };
    assert_eq!(entry.request_id.as_deref(), Some(failure.request.as_str()));
    assert_eq!(entry.code, "provider_error");
    let checkpoint = node(&before, "model_request_checkpoint");
    let failed_event = node(&before, "model_request_failed");
    edge(&before, checkpoint, failed_event, "checkpoint");
    let history = json!(recovery.history);
    let mut reply = text_response("Search complete");
    reply.usage = Usage {
        prompt_tokens: 1000,
        completion_tokens: 500,
        prompt_reported: true,
        completion_reported: true,
        ..Default::default()
    };
    let next = Arc::new(ScriptedProvider::new(vec![reply]));
    wb.register_provider("default", next.clone());
    wb.retry_model_request(card).unwrap();
    let received = first.recorded();
    let [_, original] = &received[..] else {
        panic!("original saved call must follow the tool")
    };
    assert!(
        original.messages.iter().flat_map(|m| &m.content).any(|block|
            matches!(block, ContentBlock::ToolResult { tool_use_id, content, is_error: false, .. }
                if tool_use_id == "find-1" && content.contains("fixture-note.txt"))),
        "saved call must include the completed search result"
    );
    let recovered = next.recorded();
    let [resent] = &recovered[..] else {
        panic!("exactly one continuation call")
    };
    assert_eq!(
        json!(resent),
        json!(original),
        "resume must send the saved request"
    );
    let state = api::model_request_recovery(&wb.db, "p1", card).unwrap();
    assert_eq!(state.state, "recovered");
    assert_eq!(
        json!(state.history),
        history,
        "recovery must preserve failure history"
    );
    let (ended, after) = run_view(&wb);
    assert_eq!(ended.root_turn_id, failed.root_turn_id);
    assert_eq!((ended.status.as_str(), ended.resumes), ("ended", 1));
    let resume = node(&after, "resume");
    edge(&after, failed.root_turn_id, resume, "resume");
    edge(&after, checkpoint, failed_event, "checkpoint");
    edge(
        &after,
        checkpoint,
        node(&after, "model_request_recovered"),
        "checkpoint",
    );
    assert_eq!(node(&after, "tool_called"), node(&before, "tool_called"));
    let detail = api::execution_node(
        &wb.db,
        "p1",
        &wb.repo_root,
        after.root,
        checkpoint,
        after.water,
    )
    .unwrap();
    assert_eq!(detail.ledger_state.as_deref(), Some("failed"));
    assert_eq!(
        detail.known_cost_mc, None,
        "unreported failure cost stays unknown"
    );
    let after_rows = attempts(&wb, activation(&after));
    let [old_tool, old_failure, new_send] = &after_rows[..] else {
        panic!("recovery must append exactly one receipt")
    };
    assert_eq!(old_tool.request, tool_send.request);
    assert_eq!(
        json!(old_failure),
        json!(failure),
        "original failed receipt must survive recovery intact"
    );
    assert_ne!(new_send.request, old_failure.request);
    assert_eq!(
        (new_send.root_turn_id, new_send.turn_id),
        (Some(after.root), Some(resume))
    );
    assert_eq!(
        (
            new_send.state.as_deref(),
            new_send.booked_mc,
            new_send.cost_known
        ),
        (Some("succeeded"), 300, true)
    );
    println!("activation={} resumes={} checkpoint={} card={} history={} ({}) continuation={} (turn {}, {} mc) sends={}",
        after.root, ended.resumes, checkpoint, state.recovery_id, old_failure.request, old_failure.state.as_deref().unwrap(),
        new_send.request, resume, new_send.booked_mc, after_rows.len());
}

#[test]
fn legacy_receipt_without_an_origin_stays_detached() {
    let dir = tempfile::tempdir().unwrap();
    let wb = replay_host(dir.path());
    let root = wb
        .db
        .append_event("p1", EventKind::TurnStarted, json!({}), Some("a0"), None)
        .unwrap();
    let envelope = wb
        .db
        .append_event(
            "p1",
            EventKind::System,
            json!({"kind":"request_envelope","turn_id":root}),
            Some("a0"),
            None,
        )
        .unwrap();
    // I05 historical row: same project and actor, adjacent envelope, no saved link.
    wb.db.conn().execute("INSERT INTO usage(project_id,agent_id,record_kind,request_id,purpose,request_state,cost_known)
        VALUES('p1','a0','request','request1','turn','failed',0)", []).unwrap();
    let (legacy, graph) = run_view(&wb);
    assert_eq!(legacy.gap.as_deref(), Some("legacy"));
    assert_eq!(legacy.status, "unknown");
    assert_eq!(node(&graph, "request_envelope"), envelope);
    assert!(attempts(&wb, AttemptScope::Event { event: envelope }).is_empty());
    assert!(attempts(&wb, activation(&graph)).is_empty());
    let rows = attempts(&wb, AttemptScope::Detached);
    let [orphan] = &rows[..] else {
        panic!("one historical receipt must remain visible")
    };
    assert_eq!(
        (orphan.request.as_str(), orphan.state.as_deref()),
        ("request1", Some("failed"))
    );
    assert!(orphan.origin_event.is_none() && orphan.root_turn_id.is_none() && !orphan.cost_known);
    println!(
        "activation={} status={} gap={} detached={} origin={:?} cost_known={}",
        graph.root,
        legacy.status,
        legacy.gap.unwrap(),
        orphan.request,
        orphan.origin_event,
        orphan.cost_known
    );
}
