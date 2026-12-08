//! I05/I12 v1 offline fixture. The real turn emits two failures, a tool
//! response and a final response; observations use the normal workbench APIs.
use hexagon_core::{
    api,
    provider::{ChatRequest, ChatResponse, ModelProvider, ProviderError, Usage},
    trace::execution::{
        attempts::{AttemptQuery, AttemptScope},
        evidence::EvidenceQuery,
    },
    turn::{text_response, tool_response},
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

#[cfg(test)]
#[path = "request_attempt_links/replay.rs"]
mod request_replay;

struct RetryTool {
    calls: AtomicUsize,
    extra_failures: usize,
    exit_on_output: bool,
}
impl ModelProvider for RetryTool {
    fn is_scripted(&self) -> bool {
        true
    }
    fn billing_model(&self) -> Option<&str> {
        Some("configured-model")
    }
    fn stream(
        &self,
        req: &ChatRequest,
        sink: &mut hexagon_core::provider::StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        let response = self.complete(req)?;
        // The tool-only response can still have streamed thinking first.
        sink(&hexagon_core::provider::StreamDelta::Text(String::new()));
        sink(&hexagon_core::provider::StreamDelta::Thinking(
            "checking".into(),
        ));
        if self.exit_on_output {
            std::process::exit(73);
        }
        sink(&hexagon_core::provider::StreamDelta::Text("ready".into()));
        Ok(response)
    }
    fn complete(&self, _: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let Some(i) = self
            .calls
            .fetch_add(1, Ordering::SeqCst)
            .checked_sub(self.extra_failures)
        else {
            return Err(ProviderError::Transport("synthetic offline".into()));
        };
        let usage = Usage {
            observed_model: Some("returned-model".into()),
            prompt_tokens: 1000,
            completion_tokens: 500,
            prompt_reported: true,
            completion_reported: i != 1,
            ..Default::default()
        };
        match i {
            0 => Err(ProviderError::Transport("lost before usage".into())),
            1 => Err(ProviderError::WithUsage(
                Box::new(ProviderError::Transport("lost after usage".into())),
                Usage {
                    completion_tokens: 0,
                    ..usage
                },
            )),
            2 | 3 => {
                let mut r = if i == 2 {
                    tool_response(vec![("local-1", "fs_find", json!({"pattern":"*.txt"}))])
                } else {
                    text_response("done")
                };
                r.usage = usage;
                Ok(r)
            }
            _ => Err(ProviderError::ScriptExhausted),
        }
    }
}

// The owner can draw independently of a role turn. Use the image writer and
// a local synthetic 503 so the unlinked list exercises its post-return ledger.
fn independent_image(wb: &api::Workbench, root: &Path, exit_on_post: bool) {
    use hexagon_core::{
        artist_proposal::{create, DrawCtx},
        credentials::{provider_key_name, CredentialStore, MemoryStore},
        image_gen::ImageAccess,
        provider_config::{ProviderDef, ProviderDoc, SlotBinding},
    };
    use std::io::{BufRead, BufReader, Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", server.local_addr().unwrap());
    let writer = wb.db.open_control_peer().unwrap();
    let reader = wb.db.open_control_peer().unwrap();
    let path = root.to_string_lossy().into_owned();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut input = BufReader::new(&stream);
        let mut len = None;
        for line in input.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("Content-Length") {
                    len = Some(value.trim().parse::<usize>().unwrap());
                }
            }
        }
        let mut body = vec![0; len.unwrap()];
        input.read_exact(&mut body).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["model"],
            "local-image"
        );
        if exit_on_post {
            std::process::exit(73);
        }
        // Stall booking after the POST. The real workbench reader must retain the
        // completed duration and its refresh signal until the receipt is visible.
        writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        stream
            .write_all(
                b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let detached = api::request_attempts(
            &reader,
            "p1",
            &path,
            1,
            &AttemptQuery {
                scope: AttemptScope::Detached,
                cursor: None,
                limit: None,
            },
        )
        .unwrap();
        assert_eq!(detached.awaiting_image_receipt, Some(true));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        loop {
            let page = api::request_attempts(
                &reader,
                "p1",
                &path,
                1,
                &AttemptQuery {
                    scope: AttemptScope::ImageGaps,
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap();
            let row = &page.attempts[0];
            assert_eq!(row.state.as_deref(), Some("pending"));
            assert!(row.live_elapsed_ms.is_some());
            if let Some(duration) = row.timing.as_ref().and_then(|t| t.elapsed_ms) {
                assert_eq!(row.live_elapsed_ms, Some(duration));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing returned sample while settlement blocked"
            );
            std::thread::yield_now();
        }
        writer.conn().execute_batch("COMMIT").unwrap();
    });
    let creds = Arc::new(MemoryStore::default());
    creds.set(&provider_key_name("local"), "fixture").unwrap();
    let mut doc = ProviderDoc::default();
    doc.providers.push(ProviderDef {
        id: "local".into(),
        name: "local".into(),
        kind: hexagon_core::provider::ProviderKind::OpenAi,
        base_url: base,
        models: vec![],
        enabled: true,
    });
    doc.slots.insert(
        "image".into(),
        SlotBinding {
            provider_id: "local".into(),
            model: "local-image".into(),
        },
    );
    let ep = ImageAccess::new(creds).endpoint(&doc).unwrap();
    let result = create(
        &DrawCtx {
            db: &wb.db,
            root,
            project_id: "p1",
            agent_id: None,
            stage_run_id: None,
        },
        &ep,
        "local",
        &[("QA".into(), "Synthetic avatar".into())],
    )
    .unwrap();
    assert!(result.items[0].failure.is_some());
    handle.join().unwrap();
}

pub fn fixture(root: &Path) -> Value {
    run_fixture(root, 0, false)
}
pub fn outage_fixture(root: &Path) -> Value {
    run_fixture(root, 2, false)
}
fn fixture_host(root: &Path) -> api::Workbench {
    let wb = api::Workbench::open_evaluation_host(root).unwrap();
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0','p1','QA')",
            [],
        )
        .unwrap();
    hexagon_core::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    std::fs::write(
        root.join(".hexagon/prices.json"),
        r#"{"default":{"prompt_per_1k_mc":100,"completion_per_1k_mc":400}}"#,
    )
    .unwrap();
    wb
}

fn run_retry_turn(wb: &mut api::Workbench, extra: usize, exit_on_output: bool) {
    wb.wait_policy.probe_interval = std::time::Duration::from_millis(12);
    let p = Arc::new(RetryTool {
        calls: AtomicUsize::new(0),
        extra_failures: extra,
        exit_on_output,
    });
    wb.register_provider("default", p.clone());
    wb.run_instance("a0", "Find text files").unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 4 + extra);
}

fn run_fixture(root: &Path, extra: usize, exit_on_output: bool) -> Value {
    let mut wb = fixture_host(root);
    run_retry_turn(&mut wb, extra, exit_on_output);
    independent_image(&wb, root, false);
    let activation =
        api::execution_list(&wb.db, "p1", root.to_str().unwrap(), 3, &Default::default()).unwrap();
    assert_eq!(activation.rows.len(), 1);
    let turn = &activation.rows[0];
    let graph = api::execution_graph(
        &wb.db,
        "p1",
        root,
        3,
        &EvidenceQuery {
            event: turn.root_turn_id,
            water: None,
            cursor: None,
            limit: None,
        },
    )
    .unwrap();
    let tool = graph
        .nodes
        .iter()
        .find(|n| n.kind == "tool_called")
        .unwrap()
        .id;
    let envelope = graph
        .edges
        .iter()
        .find(|e| e.to == tool && e.relation == "request")
        .unwrap()
        .from;
    let mut details = serde_json::Map::new();
    for n in &graph.nodes {
        let d =
            api::execution_node(&wb.db, "p1", root, turn.root_turn_id, n.id, graph.water).unwrap();
        details.insert(n.id.to_string(), json!(d));
    }
    let list = |scope| {
        api::request_attempts(
            &wb.db,
            "p1",
            root.to_str().unwrap(),
            3,
            &AttemptQuery {
                scope,
                cursor: None,
                limit: None,
            },
        )
        .unwrap()
    };
    let rows = list(AttemptScope::Event { event: envelope });
    let a = &rows.attempts;
    assert_eq!(a.len(), 3 + extra);
    assert_eq!(
        a[extra..]
            .iter()
            .map(|r| r.state.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["failed", "failed", "succeeded"]
    );
    assert_eq!(
        a[extra..]
            .iter()
            .map(|r| (r.booked_mc, r.cost_known))
            .collect::<Vec<_>>(),
        [(0, false), (100, false), (300, true)]
    );
    assert!(a.iter().all(|r| r.origin_event == Some(envelope)
        && r.configured_model.as_deref() == Some("configured-model")));
    for (i, attempt) in a.iter().enumerate() {
        let timing = attempt.timing.as_ref().unwrap();
        assert!(timing.elapsed_ms.is_some());
        assert!(timing.ended_ms.is_some());
        assert_eq!(attempt.live_elapsed_ms, None);
        if i < 2 + extra {
            let wait = attempt.following_wait.as_ref().unwrap();
            assert_eq!(wait.after_request, attempt.request);
            assert_eq!(wait.kind, if i < 3 { "retry" } else { "network" });
            assert_eq!(
                wait.before_request.as_deref(),
                Some(a[i + 1].request.as_str())
            );
            assert!(wait.elapsed_ms.is_some());
            // The fixture has no wall-clock adjustments. Each saved wait is between sends.
            assert!(wait.started_ms >= timing.ended_ms.unwrap());
            assert!(wait.ended_ms.unwrap() <= a[i + 1].timing.as_ref().unwrap().started_ms);
            assert_eq!(timing.first_ms, None);
        } else {
            assert!(attempt.following_wait.is_none());
            assert_eq!(serde_json::to_value(timing.output).unwrap(), "thinking");
            assert!(timing.first_ms.unwrap() <= timing.elapsed_ms.unwrap());
        }
    }
    let last_three = &a[extra..];
    assert_eq!(last_three[0].observed_model, None);
    assert_eq!(
        last_three[1].observed_model.as_deref(),
        Some("returned-model")
    );
    assert_eq!(last_three[1].output_tokens, None);
    assert_eq!(last_three[1].error_code.as_deref(), Some("transport"));
    assert_eq!(last_three[2].output_per_1k_mc, Some(400));
    assert_eq!(turn.known_cost_mc, Some(700));
    assert_eq!(turn.unknown_costs, 2 + extra as u32);
    // Totals retain the known portion of partially priced sends.
    assert_eq!(hexagon_core::usage::spent_mc(&wb.db, "p1").unwrap(), 700);
    let retries = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "provider_retry")
        .collect::<Vec<_>>();
    assert_eq!(retries.len(), (2 + extra).min(3));
    for (retry, expected) in retries.into_iter().zip(a) {
        assert!(graph
            .edges
            .iter()
            .any(|e| e.to == retry.id && e.from == envelope));
        assert_eq!(
            list(AttemptScope::Event { event: retry.id }).attempts[0].request,
            expected.request
        );
    }
    let detached = list(AttemptScope::Detached);
    assert_eq!(detached.attempts.len(), 1);
    assert!(detached.awaiting_image_receipt.is_none());
    let image = &detached.attempts[0];
    assert_eq!(image.purpose.as_deref(), Some("artist_image"));
    assert_eq!(image.origin_ref.as_deref(), Some("ap1"));
    assert_eq!(image.origin_kind.as_deref(), Some("artist_image_request"));
    assert_eq!(image.http_status, Some(503));
    let timing = image.timing.as_ref().unwrap();
    assert_eq!(serde_json::to_value(timing.source).unwrap(), "image");
    assert_eq!(
        serde_json::to_value(timing.output).unwrap(),
        "non_streaming"
    );
    assert!(timing.elapsed_ms.is_some() && timing.first_ms.is_none());
    assert!(!image.cost_known);
    assert!(image.origin_event.is_some());
    assert!(graph.nodes.iter().all(|n| Some(n.id) != image.origin_event));
    let waterfall = list(AttemptScope::Activation {
        root: turn.root_turn_id,
        water: graph.water,
    });
    assert_eq!(waterfall.attempts.len(), 4 + extra);
    json!({"schema":1,"waterfall":waterfall,"overview":activation,"graph":graph,"details":details,"attempts":rows,"tool":tool,"envelope":envelope,"detached":detached})
}

#[test]
fn three_attempts_one_tool_and_exact_costs() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path());
}

#[test]
fn network_wait_is_separate_from_every_probe_and_send() {
    let tmp = tempfile::tempdir().unwrap();
    outage_fixture(tmp.path());
}

// A separate process leaves the OS locks and append-only milestones exactly as
// a host exit would. No inferred end, sleeps or external connection.
#[test]
fn reopen_after_dispatch_preserves_probe_and_unbooked_image() {
    const ROOT: &str = "HEXAGON_I08_CRASH_FIXTURE_ROOT";
    const MODE: &str = "HEXAGON_I08_CRASH_FIXTURE_MODE";
    if let Some(path) = std::env::var_os(ROOT) {
        let root = Path::new(&path);
        if std::env::var(MODE).unwrap() == "image" {
            let wb = api::Workbench::open_evaluation_host(root).unwrap();
            independent_image(&wb, root, true);
        } else {
            run_fixture(root, 2, true);
        }
        panic!("the test subprocess must exit at the selected boundary");
    }
    for mode in ["probe", "image"] {
        let tmp = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "reopen_after_dispatch_preserves_probe_and_unbooked_image",
            ])
            .env(ROOT, tmp.path())
            .env(MODE, mode)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(73),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let wb = api::Workbench::open_evaluation_host(tmp.path()).unwrap();
        let read = |scope| {
            api::request_attempts(
                &wb.db,
                "p1",
                tmp.path().to_str().unwrap(),
                2,
                &AttemptQuery {
                    scope,
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap()
        };
        if mode == "image" {
            let gaps = read(AttemptScope::ImageGaps);
            assert_eq!(gaps.missing_image_events.len(), 1);
            let event = gaps.missing_image_events[0];
            for page in [gaps, read(AttemptScope::Event { event })] {
                let row = &page.attempts[0];
                let t = row.timing.as_ref().unwrap();
                assert_eq!(row.request, "request1");
                assert_eq!(row.live_elapsed_ms, None);
                assert_eq!(row.state.as_deref(), Some("outcome_unknown"));
                assert_eq!(serde_json::to_value(t.output).unwrap(), "non_streaming");
                assert!(t.ended_ms.is_none() && t.elapsed_ms.is_none());
            }
            assert_eq!(
                wb.db
                    .conn()
                    .query_row(
                        "SELECT count(*) FROM usage WHERE record_kind='request'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
        } else {
            let overview = api::execution_list(
                &wb.db,
                "p1",
                tmp.path().to_str().unwrap(),
                2,
                &Default::default(),
            )
            .unwrap();
            let root = overview.rows[0].root_turn_id;
            let page = read(AttemptScope::Activation {
                root,
                water: overview.latest_event,
            });
            let prior = &page.attempts[3];
            let probe = &page.attempts[4];
            assert_eq!(
                prior
                    .following_wait
                    .as_ref()
                    .unwrap()
                    .before_request
                    .as_deref(),
                Some(probe.request.as_str())
            );
            let t = probe.timing.as_ref().unwrap();
            assert!(
                probe.live_elapsed_ms.is_none() && t.elapsed_ms.is_none() && t.ended_ms.is_none()
            );
            assert!(t.first_ms.is_some());
            assert_eq!(serde_json::to_value(t.output).unwrap(), "thinking");
        }
    }
}
