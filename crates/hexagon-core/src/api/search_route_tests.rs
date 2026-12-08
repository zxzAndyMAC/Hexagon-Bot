//! R01 / ADR 0095 end-to-end tests: real local HTTP fixtures (catalog fetch -> Native,
//! OpenAI + claude model -> Local custom HTTP search, custom Anthropic unproven fallback),
//! planning/closed-choice isolation, Workbench recovery staleness/revocation/legacy handling,
//! subagent route isolation, and concurrent config drift during retries.

use super::*;
use crate::credentials::{CredentialStore, MemoryStore};
use crate::provider::{ChatRequest, ChatResponse, ModelProvider, ProviderError, ProviderKind};
use crate::provider_config::{
    ModelEntry, NativeWebSearchMeta, NativeWebSearchSupport, ProviderDef, ProviderDoc, SearchCfg,
    SlotBinding,
};
use crate::search_route::{SearchRoute, ANTHROPIC_WEB_SEARCH_TOOL_VERSION};
use crate::turn::{text_response, tool_response};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

fn read_http_request(socket: &mut std::net::TcpStream) -> (String, String) {
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut tmp).unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_len = headers
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = socket.read(&mut tmp).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + content_len]).to_string();
    (headers, body)
}

fn write_json_response(socket: &mut std::net::TcpStream, status: &str, body: &Value) {
    let text = body.to_string();
    write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        text.len(),
        text
    )
    .unwrap();
}

type CapturedHttpRequests = Arc<Mutex<Vec<(String, Value)>>>;

struct FailingSearchCredentialStore;

impl CredentialStore for FailingSearchCredentialStore {
    fn get(&self, _name: &str) -> Result<Option<String>, crate::credentials::CredError> {
        Err(crate::credentials::CredError::Store(
            "injected pre-dispatch credential failure".into(),
        ))
    }

    fn set(&self, _name: &str, _value: &str) -> Result<(), crate::credentials::CredError> {
        Ok(())
    }

    fn delete(&self, _name: &str) -> Result<(), crate::credentials::CredError> {
        Ok(())
    }
}

pub(super) fn spawn_http_server(
    responses: Vec<Value>,
) -> (String, CapturedHttpRequests, std::thread::JoinHandle<()>) {
    spawn_http_server_with_status(responses, "200 OK")
}

fn spawn_http_server_with_status(
    responses: Vec<Value>,
    status: &'static str,
) -> (String, CapturedHttpRequests, std::thread::JoinHandle<()>) {
    spawn_http_fixture(responses, status, None)
}

fn spawn_http_fixture(
    responses: Vec<Value>,
    status: &'static str,
    stream_at: Option<usize>,
) -> (String, CapturedHttpRequests, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let rec_clone = recorded.clone();
    let handle = std::thread::spawn(move || {
        for (index, resp) in responses.into_iter().enumerate() {
            let (mut socket, _) = listener.accept().unwrap();
            let (headers, body) = read_http_request(&mut socket);
            let parsed_body = if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&body).unwrap_or(Value::String(body))
            };
            // Keep the complete request headers in the fixture record so
            // authorization and method/path are asserted from wire evidence.
            rec_clone.lock().unwrap().push((headers, parsed_body));
            if stream_at == Some(index) {
                let mut events = String::new();
                let mut emit = |name: &str, data: Value| {
                    events.push_str(&format!("event: {name}\ndata: {data}\n\n"));
                };
                for (i, block) in resp["content"].as_array().unwrap().iter().enumerate() {
                    let mut initial = block.clone();
                    if block["type"] == "text" {
                        initial = json!({"type":"text","text":""});
                    }
                    emit(
                        "content_block_start",
                        json!({"index":i,"content_block":initial}),
                    );
                    if block["type"] == "text" {
                        emit(
                            "content_block_delta",
                            json!({"index":i,"delta":{"type":"text_delta","text":block["text"]}}),
                        );
                        for citation in block["citations"].as_array().into_iter().flatten() {
                            emit(
                                "content_block_delta",
                                json!({"index":i,"delta":{"type":"citations_delta","citation":citation}}),
                            );
                        }
                    }
                    emit("content_block_stop", json!({"index":i}));
                }
                emit(
                    "message_delta",
                    json!({"delta":{"stop_reason":resp["stop_reason"]},"usage":resp["usage"]}),
                );
                emit("message_stop", json!({}));
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", events.len(), events).unwrap();
            } else {
                write_json_response(&mut socket, status, &resp);
            }
        }
    });
    (format!("http://{addr}"), recorded, handle)
}

fn active_worker_wb(dir: &Path) -> Workbench {
    let wb = Workbench::for_test(dir, &["worker"], None).unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb
}

/// Real HTTP fixture Test A:
/// 1. Fetch `/v1/models` with `capabilities.server_tools.web_search: { supported: true, type: "web_search_20250305" }`.
/// 2. Save via `provider_admin` (exercising hidden_url mask/restore), reload providers on Workbench.
/// 3. Run a turn with `plan_first: true` (`dispatch`):
///    - Planning call has ZERO tools and NO `web_search_20250305`.
///    - Execution call injects `web_search_20250305` and omits local function `web_search`.
/// 4. Closed-choice (`pm_route::choice_request`) against the SAME `HttpProvider` has ZERO tools.
#[test]
fn r01_http_fixture_catalog_fetch_enables_native_and_keeps_planning_and_choice_tool_free() {
    native_search_round_trip(None);
}

#[test]
fn r04_streamed_http_reply_reopens_with_the_same_public_and_native_history() {
    native_search_round_trip(Some(2));
}

fn native_search_round_trip(stream_at: Option<usize>) {
    let dir = tempfile::tempdir().unwrap();
    let _cfg = crate::provider_config::fixture_path(dir.path().join("providers.json"));
    let store = Arc::new(MemoryStore::default());
    store.set("provider/anth", "test-key").unwrap();

    let (base_url, recorded, handle) = spawn_http_fixture(
        vec![
            // 1. GET /v1/models
            json!({
                "data": [{
                    "id": "claude-sonnet-4",
                    "display_name": "Claude Sonnet 4",
                    "capabilities": {
                        "server_tools": {
                            "web_search": {
                                "supported": true,
                                "type": ANTHROPIC_WEB_SEARCH_TOOL_VERSION
                            }
                        }
                    }
                }],
                "has_more": false
            }),
            // 2. POST /v1/messages (planning call)
            json!({
                "content": [{"type": "text", "text": "Plan: check facts."}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }),
            // 3. POST /v1/messages (execution call)
            json!({
                "content": [
                    {"type": "server_tool_use", "id": "srv1", "name": "web_search", "input": {"query": "rust 1.98"}},
                    {"type": "web_search_tool_result", "tool_use_id": "srv1", "content": [{"type": "web_search_result", "title": "Rust", "url": "https://rust-lang.org", "encrypted_content":"fixture-private-result"}]},
                    {"type": "text", "text": "Done using native search.", "citations": [{
                        "type":"web_search_result_location","url":"https://source.example.test/article",
                        "title":"Synthetic source","encrypted_index":"fixture-ref","cited_text":"Synthetic excerpt"
                    }]}
                ],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 20, "output_tokens": 10}
            }),
            // 4. POST /v1/messages (closed-choice request)
            json!({
                "content": [{"type": "text", "text": "A"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 5, "output_tokens": 1}
            }),
            json!({"content":[{"type":"text","text":"continued"}],"stop_reason":"end_turn"}),
        ],
        "200 OK",
        stream_at,
    );

    let initial_def = ProviderDef {
        id: "anth".into(),
        name: "Anthropic Fixture".into(),
        kind: ProviderKind::Anthropic,
        base_url: base_url.clone(),
        models: vec![],
        enabled: true,
    };
    crate::provider_admin::save(initial_def, None, store.as_ref()).unwrap();
    let fetched = crate::provider_admin::fetch_models("anth", store.as_ref()).unwrap();
    assert_eq!(fetched.len(), 1);
    assert_eq!(
        fetched[0].native_web_search.as_ref().map(|m| m.support),
        Some(NativeWebSearchSupport::Supported)
    );
    // Persist fetched models back through provider_admin::save (mirrors UI probeAndMerge).
    let mut listed = crate::provider_admin::list(store.as_ref()).unwrap();
    listed.providers[0].def.models = fetched;
    crate::provider_admin::save(listed.providers[0].def.clone(), None, store.as_ref()).unwrap();
    crate::provider_admin::set_binding("default", "anth", "claude-sonnet-4").unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.creds = store.clone();
    wb.reload_providers();
    wb.dispatch("worker", "Check Rust release.", &[]).unwrap();

    // R04: exercise the persisted timeline row produced by the actual HTTP adapter and turn.
    let timeline = wb.db.timeline("p1", None, 200, None).unwrap();
    let reply = timeline
        .iter()
        .filter_map(|i| i.message.as_ref())
        .find(|m| m.body == "Done using native search.")
        .unwrap();
    let view = serde_json::to_value(reply).unwrap();
    assert_eq!(
        view["sources"][0]["url"],
        "https://source.example.test/article"
    );
    assert!(!view.to_string().contains("fixture-ref"));

    // Closed-choice request on the SAME HttpProvider must never receive search tools.
    let choice_req = crate::pm_route::choice_request("default", "Pick A or B");
    let prov = crate::provider_config::resolve_slot(&wb.providers, "default").unwrap();
    prov.complete(&choice_req).unwrap();

    // R04: reopen the synthetic DB before using the product activation history reader.
    let copy = dir.path().join("reopened.sqlite");
    wb.db
        .conn()
        .execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
        .unwrap();
    wb.db = crate::db::Db::open(&copy).unwrap();
    assert_eq!(
        wb.db
            .search_source_url("p1", reply.id, 0)
            .unwrap()
            .as_deref(),
        Some("https://source.example.test/article")
    );
    assert_eq!(wb.db.search_source_url("other", reply.id, 0).unwrap(), None);
    assert_eq!(wb.db.search_source_url("p1", reply.id, 1).unwrap(), None);
    let public = serde_json::to_string(&timeline).unwrap();
    assert!(!public.contains("fixture-ref") && !public.contains("fixture-private-result"));
    let actions: i64 = wb
        .db
        .conn()
        .query_row("SELECT COUNT(*) FROM tool_actions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        actions, 0,
        "server search must never enter the local tool ledger"
    );
    let resumed = wb.activation_resume("a0", None, None).unwrap();
    let continuation = ChatRequest {
        messages: resumed.history,
        ..choice_req
    };
    prov.complete(&continuation).unwrap();
    handle.join().unwrap();
    let reqs = recorded.lock().unwrap();
    // R04 adds one explicit continuation after the four unchanged R01 requests.
    assert_eq!(reqs.len(), 5);
    let replay = reqs[4].1["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .collect::<Vec<_>>();
    assert!(replay.iter().any(|b| b["type"] == "web_search_tool_result"
        && b["content"][0]["encrypted_content"] == "fixture-private-result"));
    assert!(replay
        .iter()
        .any(|b| b["type"] == "text" && b["citations"][0]["encrypted_index"] == "fixture-ref"));
    assert!(!replay.iter().any(|b| b["type"] == "tool_use"));
    assert!(reqs[0].0.starts_with("GET /v1/models"));

    // Request 1: planning call -> ZERO tools (no native web_search injected!).
    assert!(
        reqs[1].1.get("tools").is_none(),
        "planning call must have no tools: {}",
        reqs[1].1
    );

    // Request 2: execution call -> native web_search_20250305 present, NO local function web_search!
    let exec_tools = reqs[2].1["tools"].as_array().unwrap();
    assert!(
        exec_tools
            .iter()
            .any(|t| t["type"] == ANTHROPIC_WEB_SEARCH_TOOL_VERSION && t["name"] == "web_search"),
        "execution call must inject native web_search_20250305"
    );
    assert!(
        !exec_tools
            .iter()
            .any(|t| t["name"] == "web_search" && t.get("input_schema").is_some()),
        "execution call must not also list local function web_search"
    );

    // Request 3: closed-choice call -> ZERO tools!
    assert!(
        reqs[3].1.get("tools").is_none(),
        "closed-choice call must have no tools: {}",
        reqs[3].1
    );
}

/// Real HTTP fixture Test B (R01-AC1 end-to-end):
/// Non-Anthropic OpenAI provider with `claude-sonnet-4` (`caps: ["web"]`) + local custom HTTP search
/// exposes local `web_search`, injects NO native server tools, executes real HTTP search, and feeds
/// `{title, url, snippet}` into round 2.
#[test]
fn r01_http_fixture_openai_claude_model_uses_configured_local_http_search() {
    let dir = tempfile::tempdir().unwrap();
    let _cfg = crate::provider_config::fixture_path(dir.path().join("providers.json"));
    let store = Arc::new(MemoryStore::default());
    store.set("provider/or", "or-key").unwrap();

    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [
            {"title": "Rust Docs", "url": "https://doc.rust-lang.org", "content": "Official docs"}
        ]
    })]);
    let (model_base, model_reqs, model_handle) = spawn_http_server(vec![
        // Round 1: model calls local web_search
        json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "web_search", "arguments": "{\"query\":\"rust docs\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 12, "completion_tokens": 6}
        }),
        // Round 2: model answers using local search result
        json!({
            "choices": [{
                "message": {"role": "assistant", "content": "Found https://doc.rust-lang.org"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 30, "completion_tokens": 8}
        }),
    ]);

    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter".into(),
            kind: ProviderKind::OpenAi,
            base_url: format!("{model_base}/v1"),
            models: vec![ModelEntry {
                id: "anthropic/claude-sonnet-4".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "anthropic/claude-sonnet-4".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "custom".into(),
            endpoint: Some(format!("{search_base}/search")),
        }),
    };
    std::fs::write(
        dir.path().join("providers.json"),
        serde_json::to_string(&doc).unwrap(),
    )
    .unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    wb.creds = store;
    wb.reload_providers();
    let out = wb.run_instance("a0", "Find Rust docs.").unwrap();
    assert_eq!(out, TurnOutcome::Finished);

    model_handle.join().unwrap();
    search_handle.join().unwrap();

    let mreqs = model_reqs.lock().unwrap();
    assert_eq!(mreqs.len(), 2);
    let tools = mreqs[0].1["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|t| t["function"]["name"] == "web_search"),
        "OpenAI slot with claude-sonnet-4 + web cap must still expose local web_search"
    );
    assert!(
        !mreqs[0]
            .1
            .to_string()
            .contains(ANTHROPIC_WEB_SEARCH_TOOL_VERSION),
        "Local route must never inject Anthropic native server tool"
    );
    let round2_str = mreqs[1].1.to_string();
    assert!(round2_str.contains("https://doc.rust-lang.org"));

    let sreqs = search_reqs.lock().unwrap();
    assert_eq!(sreqs.len(), 1);
    assert!(sreqs[0].0.contains("q=rust+docs") || sreqs[0].0.contains("q=rust%20docs"));
}

/// R02 AC1/AC6: the Workbench executes the frozen local DeepSeek route for two
/// model rounds. The production adapter endpoint remains fixed; only this test
/// injects its adapter with a loopback endpoint so the request contract is
/// observed without credentials or a supplier call.
#[test]
fn r02_workbench_deepseek_fixture_posts_contract_and_returns_only_three_fields() {
    let dir = tempfile::tempdir().unwrap();
    let _cfg = crate::provider_config::fixture_path(dir.path().join("providers.json"));
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();

    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [{
            "title": "Fixture title",
            "url": "https://example.test/result",
            "snippet": "Fixture snippet",
            "summary": "must not escape adapter",
            "extra_field": "must not escape adapter"
        }]
    })]);
    let (model_base, model_reqs, model_handle) = spawn_http_server(vec![
        json!({
            "choices": [{
                "message": {"role": "assistant", "tool_calls": [{
                    "id": "deepseek-call-1", "type": "function",
                    "function": {"name": "web_search", "arguments": "{\"query\":\"  DeepSeek 查询  \",\"count\":2}"}
                }]},
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 12, "completion_tokens": 6}
        }),
        json!({
            "choices": [{
                "message": {"role": "assistant", "content": "Fixture title: https://example.test/result"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 30, "completion_tokens": 8}
        }),
    ]);

    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: format!("{model_base}/v1"),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(
        dir.path().join("providers.json"),
        serde_json::to_string(&doc).unwrap(),
    )
    .unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("{search_base}/v1/tools/search"),
        store,
    ));
    let out = wb
        .run_instance("a0", "Use the configured search slot.")
        .unwrap();
    assert_eq!(out, TurnOutcome::Finished);
    model_handle.join().unwrap();
    search_handle.join().unwrap();

    let sreqs = search_reqs.lock().unwrap();
    assert_eq!(sreqs.len(), 1, "DeepSeek adapter must send exactly once");
    assert!(sreqs[0].0.starts_with("POST /v1/tools/search HTTP/1.1"));
    assert!(sreqs[0]
        .0
        .lines()
        .any(|line| line.eq_ignore_ascii_case("authorization: Bearer fixture-deepseek-key")));
    assert_eq!(sreqs[0].1["query"], "DeepSeek 查询");
    assert_eq!(sreqs[0].1["count"], 2);
    assert_eq!(sreqs[0].1["need_content"], false);
    let (search_state, cost_known, search_rows): (String, i64, i64) = wb
        .db
        .conn()
        .query_row(
            "SELECT request_state, cost_known, COUNT(*) OVER () FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(search_state, "succeeded");
    assert_eq!(cost_known, 0, "non-empty success has no local price basis");
    assert_eq!(search_rows, 1, "one action identity produces one usage row");
    let mreqs = model_reqs.lock().unwrap();
    assert_eq!(mreqs.len(), 2, "Workbench must complete both model rounds");
    let second = mreqs[1].1.to_string();
    assert!(second.contains("Fixture title"));
    assert!(second.contains("https://example.test/result"));
    assert!(second.contains("Fixture snippet"));
    assert!(!second.contains("extra_field"));
    assert!(!second.contains("must not escape adapter"));
}

/// R02 AC3/AC6: the desktop Restricted path saves the decision before the
/// first `continue_saved_permission`/`resume_action` dispatch, then preserves
/// the same unknown-cost action/usage semantics as the ordinary turn.
#[test]
fn r02_workbench_restricted_approval_disconnect_records_unknown_search_once() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = requests.clone();
    let search_handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let (_headers, _body) = read_http_request(&mut socket);
        seen.fetch_add(1, Ordering::SeqCst);
        let _ = socket.shutdown(std::net::Shutdown::Both);
    });
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("http://{addr}/v1/tools/search"),
        store,
    ));
    wb.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![tool_response(
            vec![(
                "approved-disconnect",
                "web_search",
                json!({"query": "approved disconnect"}),
            )],
        )])),
    );
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search after owner approval.")
        .unwrap()
    else {
        panic!("Restricted mode must queue a permission card");
    };
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    let error = wb.continue_saved_permission(&question_id).unwrap_err();
    assert!(error.to_string().contains("OutcomeUnknown") || error.to_string().contains("unknown"));
    search_handle.join().unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let (rows, state, cost_known): (i64, String, i64) = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*), request_state, cost_known FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        rows, 1,
        "approved disconnect must record one search usage row"
    );
    assert_eq!(state, "outcome_unknown");
    assert_eq!(
        cost_known, 0,
        "unknown result must not claim known zero cost"
    );

    // A later exact resume cannot re-dispatch an unknown action or add another
    // usage row; owner reconciliation remains the explicit next step.
    let action_id: String = wb
        .db
        .conn()
        .query_row(
            "SELECT id FROM tool_actions WHERE question_id=?1",
            [&question_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(wb.resume_tool_action(&action_id).is_err());
    let count: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

/// R02 AC3/AC6: desktop approval is a durable two-step boundary.  Saving the
/// decision alone never sends; the first continue sends exactly once and the
/// non-empty local success remains cost-unknown without a supplier price.
#[test]
fn r02_workbench_saved_permission_nonempty_success_records_unknown_once() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [{
            "title": "Saved decision result",
            "url": "https://example.test/saved",
            "snippet": "local fixture"
        }]
    })]);
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("{search_base}/v1/tools/search"),
        store,
    ));
    let provider = Arc::new(crate::provider::ScriptedProvider::new(vec![
        tool_response(vec![(
            "saved-success",
            "web_search",
            json!({"query": "saved success"}),
        )]),
        text_response("permission is saved; resume the search"),
        text_response("completed from saved search"),
    ]));
    wb.register_provider("default", provider.clone());
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search after saving the desktop decision.")
        .unwrap()
    else {
        panic!("Restricted mode must queue before any search dispatch");
    };
    assert!(search_reqs.lock().unwrap().is_empty());
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    assert!(search_reqs.lock().unwrap().is_empty());
    wb.continue_saved_permission(&question_id).unwrap();
    search_handle.join().unwrap();

    assert_eq!(search_reqs.lock().unwrap().len(), 1);
    assert_eq!(
        provider.recorded().len(),
        3,
        "saved path preserves its model continuation rounds"
    );
    let (rows, state, cost_known): (i64, String, i64) = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*), request_state, cost_known FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((rows, state.as_str(), cost_known), (1, "succeeded", 0));
    let action_state: String = wb
        .db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE question_id=?1",
            [&question_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(action_state, "succeeded");

    // Exact replay is idempotent: no second request or ledger row.
    wb.continue_saved_permission(&question_id).unwrap();
    assert_eq!(search_reqs.lock().unwrap().len(), 1);
    let rows_after: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows_after, 1);
}

/// R02 AC3/AC6: a close-delimited response may end with normal EOF while the
/// JSON document is incomplete; the production adapter must preserve unknown
/// action/fee state after exactly one dispatched request.
#[test]
fn r02_workbench_saved_permission_close_delimited_partial_response_is_unknown_once() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let search_handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let (_headers, _body) = read_http_request(&mut socket);
        seen.fetch_add(1, Ordering::SeqCst);
        let partial = r#"{"results":[{"title":"partial"}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{partial}"
        )
        .unwrap();
        socket.shutdown(std::net::Shutdown::Both).unwrap();
    });
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("http://{addr}/v1/tools/search"),
        store,
    ));
    wb.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![
            tool_response(vec![(
                "close-delimited-partial",
                "web_search",
                json!({"query": "close delimited"}),
            )]),
            text_response("continue after partial response"),
        ])),
    );
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search after saving the desktop decision.")
        .unwrap()
    else {
        panic!("Restricted mode must queue before any search dispatch");
    };
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    assert!(wb.continue_saved_permission(&question_id).is_err());
    search_handle.join().unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let (rows, state, cost_known): (i64, String, i64) = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*), request_state, cost_known FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (rows, state.as_str(), cost_known),
        (1, "outcome_unknown", 0)
    );
    let _ = wb.continue_saved_permission(&question_id);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
}

fn run_saved_permission_deepseek_case(
    response: Value,
    status: &'static str,
    expected_action_state: &str,
    expected_cost_known: i64,
    expect_error: bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let (search_base, search_reqs, search_handle) =
        spawn_http_server_with_status(vec![response], status);
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("{search_base}/v1/tools/search"),
        store,
    ));
    let provider = Arc::new(crate::provider::ScriptedProvider::new(vec![
        tool_response(vec![(
            "saved-case",
            "web_search",
            json!({"query": "saved case"}),
        )]),
        text_response("continue after saved search"),
        text_response("completed saved search"),
    ]));
    wb.register_provider("default", provider.clone());
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search after saving the desktop decision.")
        .unwrap()
    else {
        panic!("Restricted mode must queue before any search dispatch");
    };
    assert!(search_reqs.lock().unwrap().is_empty());
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    assert!(search_reqs.lock().unwrap().is_empty());
    let continuation = wb.continue_saved_permission(&question_id);
    if expect_error {
        assert!(
            continuation.is_err(),
            "HTTP refusal must remain a visible error"
        );
    } else {
        continuation.unwrap();
    }
    search_handle.join().unwrap();

    assert_eq!(search_reqs.lock().unwrap().len(), 1);
    let (rows, state, cost_known): (i64, String, i64) = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*), request_state, cost_known FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(state, expected_action_state);
    assert_eq!(cost_known, expected_cost_known);
    let action_state: String = wb
        .db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE question_id=?1",
            [&question_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(action_state, expected_action_state);

    // Exact replay is idempotent: the saved action cannot send or ledger twice.
    let _ = wb.continue_saved_permission(&question_id);
    assert_eq!(search_reqs.lock().unwrap().len(), 1);
    let rows_after: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows_after, 1);
}

/// R02 AC3/AC6: a valid empty response is a completed, known-zero search and
/// still uses the desktop save -> continue boundary exactly once.
#[test]
fn r02_workbench_saved_permission_empty_success_records_known_zero_once() {
    run_saved_permission_deepseek_case(json!({"results": []}), "200 OK", "succeeded", 1, false);
}

/// R02 AC3/AC6: an explicit supplier refusal is a known zero-cost failure,
/// distinct from the disconnected/unknown fixture and replay-idempotent.
#[test]
fn r02_workbench_saved_permission_http_refusal_records_known_zero_once() {
    run_saved_permission_deepseek_case(
        json!({"error": "fixture refusal"}),
        "403 Forbidden",
        "failed",
        1,
        true,
    );
}

/// R02 AC3/AC6: a fee INSERT failure must roll back the action terminal state
/// and ToolResult together.  Reopen recovery then records one unknown fee fact
/// for the proven DeepSeek execution, and exact replay never sends again.
#[test]
fn r02_workbench_fee_insert_failure_rolls_back_then_reopen_recovers_once() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [{
            "title": "Transactional result",
            "url": "https://example.test/transactional",
            "snippet": "fixture"
        }]
    })]);
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb = Workbench::open_with(
        dir.path(),
        "desktop-fee-failure",
        &[("a0".into(), "worker".into())],
        None,
        store.clone(),
    )
    .unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("{search_base}/v1/tools/search"),
        store.clone(),
    ));
    let provider = Arc::new(crate::provider::ScriptedProvider::new(vec![
        tool_response(vec![(
            "transactional-search",
            "web_search",
            json!({"query": "transactional search"}),
        )]),
        text_response("intermediate continuation"),
        text_response("completed after transactional search"),
    ]));
    wb.register_provider("default", provider);
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search with transactional fee failure.")
        .unwrap()
    else {
        panic!("Restricted mode must queue the desktop decision");
    };
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    wb.db
        .conn()
        .execute_batch(
            "CREATE TRIGGER fail_deepseek_search_fee BEFORE INSERT ON usage
             WHEN NEW.record_kind='tool' AND NEW.purpose='web_search'
             BEGIN SELECT RAISE(ABORT, 'injected DeepSeek fee failure'); END;",
        )
        .unwrap();
    let first_error = wb.continue_saved_permission(&question_id).unwrap_err();
    assert!(first_error
        .to_string()
        .contains("injected DeepSeek fee failure"));
    search_handle.join().unwrap();
    assert_eq!(search_reqs.lock().unwrap().len(), 1);
    let action_id: String = wb
        .db
        .conn()
        .query_row(
            "SELECT id FROM tool_actions WHERE question_id=?1",
            [&question_id],
            |row| row.get(0),
        )
        .unwrap();
    let action_state: String = wb
        .db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE id=?1",
            [&action_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(action_state, "executing");
    let tool_results: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE project_id='p1' AND kind='tool_result' AND json_extract(payload,'$.action_id')=?1",
            [&action_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        tool_results, 0,
        "ToolResult must roll back with terminal state"
    );
    let fee_rows: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        fee_rows, 0,
        "fee row must roll back with the failed transaction"
    );

    wb.db
        .conn()
        .execute_batch("DROP TRIGGER fail_deepseek_search_fee")
        .unwrap();
    drop(wb);

    let reopened = Workbench::open_with(
        dir.path(),
        "desktop-fee-failure",
        &[("a0".into(), "worker".into())],
        None,
        store,
    )
    .unwrap();
    orchestra::write_agent_status(&reopened.db, "p1", "a0", false).unwrap();
    let recovered_state: String = reopened
        .db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE id=?1",
            [&action_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recovered_state, "unknown");
    let (rows, state, cost_known, identity): (i64, String, i64, String) = reopened
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*), request_state, cost_known, request_id FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (rows, state.as_str(), cost_known),
        (1, "outcome_unknown", 0)
    );
    assert_eq!(identity, action_id);
    assert!(reopened.resume_tool_action(&action_id).is_err());
    let rows_after: i64 = reopened
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE record_kind='tool' AND purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows_after, 1);
}

/// A credential-store failure before the adapter dispatch is a known
/// non-execution: the local listener stays at zero and this action gets no
/// fee row, even when the ledger already contains an unrelated search fact.
#[test]
fn r02_workbench_pre_dispatch_credential_failure_is_known_zero_and_unsent() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OpenRouter fixture".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.example.test/v1".into(),
            models: vec![ModelEntry {
                id: "fixture-model".into(),
                caps: vec!["tools".into(), "web".into()],
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "fixture-model".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let store: Arc<dyn CredentialStore> = Arc::new(FailingSearchCredentialStore);
    let mut wb = Workbench::open_with(
        dir.path(),
        "desktop-pre-dispatch-failure",
        &[("a0".into(), "worker".into())],
        None,
        store.clone(),
    )
    .unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Restricted)
        .unwrap();
    wb.reload_providers();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("http://{addr}/v1/tools/search"),
        store,
    ));
    wb.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![
            tool_response(vec![(
                "credential-failure",
                "web_search",
                json!({"query": "never dispatched"}),
            )]),
            text_response("known pre-dispatch failure"),
            text_response("finished after failure"),
        ])),
    );
    let baseline_ctx = crate::tools::ToolContext::for_agent(&wb.db, dir.path(), "a0");
    crate::usage::record_search_success(&wb.db, &baseline_ctx, false).unwrap();
    let before_rows: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(before_rows, 1);
    let TurnOutcome::AwaitingPermission(question_id) = wb
        .run_instance("a0", "Search with a failing credential store.")
        .unwrap()
    else {
        panic!("Restricted mode must queue before the credential read");
    };
    wb.permission_control()
        .save(&wb.db, &question_id, true, None, "activation")
        .unwrap();
    let error = wb.continue_saved_permission(&question_id).unwrap_err();
    assert!(
        error.to_string().contains("credential store"),
        "unexpected pre-dispatch error: {error}"
    );
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    let action_state: String = wb
        .db
        .conn()
        .query_row(
            "SELECT state FROM tool_actions WHERE question_id=?1",
            [&question_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(action_state, "failed");
    let after_rows: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM usage WHERE purpose='web_search'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after_rows, before_rows, "unsent action adds no fee row");
}

/// R02 AC2: the model-facing schema and the actual DeepSeek request agree at
/// both ends of the Unicode-scalar contract.  Each case is a fresh Workbench
/// and loopback fixture so the request count is independently observable.
#[test]
fn r02_workbench_deepseek_fixture_sends_unicode_query_boundaries_once() {
    fn run_case(query: String, expected: String, case: &str) {
        let dir = tempfile::tempdir().unwrap();
        let _cfg = crate::provider_config::fixture_path(dir.path().join("providers.json"));
        let store = Arc::new(MemoryStore::default());
        store
            .set("search/deepseek", "fixture-deepseek-key")
            .unwrap();
        let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
            "results": [{"title": "Boundary", "url": "https://example.test/boundary", "snippet": "ok"}]
        })]);
        let arguments = serde_json::to_string(&json!({
            "query": format!("  {query}  "),
            "count": 1,
        }))
        .unwrap();
        let (model_base, model_reqs, model_handle) = spawn_http_server(vec![
            json!({
                "choices": [{
                    "message": {"role": "assistant", "tool_calls": [{
                        "id": format!("deepseek-boundary-{case}"),
                        "type": "function",
                        "function": {"name": "web_search", "arguments": arguments}
                    }]},
                    "finish_reason": "tool_calls"
                }]
            }),
            json!({
                "choices": [{"message": {"role": "assistant", "content": "boundary complete"}, "finish_reason": "stop"}]
            }),
        ]);
        let doc = ProviderDoc {
            providers: vec![ProviderDef {
                id: "or".into(),
                name: "OpenRouter fixture".into(),
                kind: ProviderKind::OpenAi,
                base_url: format!("{model_base}/v1"),
                models: vec![ModelEntry {
                    id: "fixture-model".into(),
                    caps: vec!["tools".into(), "web".into()],
                    ..Default::default()
                }],
                enabled: true,
            }],
            slots: [(
                "default".into(),
                SlotBinding {
                    provider_id: "or".into(),
                    model: "fixture-model".into(),
                },
            )]
            .into_iter()
            .collect(),
            search: Some(SearchCfg {
                backend: "deepseek".into(),
                endpoint: None,
            }),
        };
        std::fs::write(
            dir.path().join("providers.json"),
            serde_json::to_string(&doc).unwrap(),
        )
        .unwrap();
        let mut wb = active_worker_wb(dir.path());
        // Broad is the ordinary-Allow path: no permission card, but the same
        // action receipt must still bind the frozen DeepSeek fee ownership.
        wb.set_approval_mode(crate::approval_mode::ApprovalMode::Broad)
            .unwrap();
        wb.creds = store.clone();
        wb.reload_providers();
        wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
            format!("{search_base}/v1/tools/search"),
            store,
        ));
        assert_eq!(
            wb.run_instance("a0", "Use the configured search slot.")
                .unwrap(),
            TurnOutcome::Finished,
            "{case}"
        );
        let receipts: i64 = wb
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind='system' AND json_extract(payload,'$.kind')='tool_execution_started' AND json_extract(payload,'$.search_backend')='deepseek'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            receipts, 1,
            "{case}: Allow path records one DeepSeek receipt"
        );
        model_handle.join().unwrap();
        search_handle.join().unwrap();

        let sreqs = search_reqs.lock().unwrap();
        assert_eq!(sreqs.len(), 1, "{case}: one DeepSeek request");
        assert!(sreqs[0].0.starts_with("POST /v1/tools/search HTTP/1.1"));
        assert_eq!(sreqs[0].1["query"], expected, "{case}: trim boundary");
        assert_eq!(sreqs[0].1["count"], 1);
        assert_eq!(sreqs[0].1["need_content"], false);

        let mreqs = model_reqs.lock().unwrap();
        assert_eq!(mreqs.len(), 2, "{case}: two model rounds");
        let tools = mreqs[0].1["tools"].as_array().expect("model tool schema");
        let web_search = tools
            .iter()
            .find(|tool| tool["function"]["name"] == "web_search")
            .expect("local web_search schema");
        assert_eq!(
            web_search["function"]["parameters"]["properties"]["query"]["maxLength"], 128,
            "{case}: DeepSeek schema bound"
        );
    }

    run_case("界".into(), "界".into(), "one");
    let max_query = "界".repeat(128);
    run_case(max_query.clone(), max_query, "max");
}

/// R02 AC3/AC6: freeze a Local(DeepSeek) route through Workbench, then prove
/// replay and every pending-route safety change does not send a second search.
#[test]
fn r02_deepseek_local_replay_and_pending_route_changes_have_zero_extra_sends() {
    fn deepseek_doc() -> ProviderDoc {
        ProviderDoc {
            providers: vec![ProviderDef {
                id: "or".into(),
                name: "OpenRouter fixture".into(),
                kind: ProviderKind::OpenAi,
                base_url: "https://openrouter.example.test/v1".into(),
                models: vec![ModelEntry {
                    id: "fixture-model".into(),
                    caps: vec!["tools".into(), "web".into()],
                    ..Default::default()
                }],
                enabled: true,
            }],
            slots: [(
                "default".into(),
                SlotBinding {
                    provider_id: "or".into(),
                    model: "fixture-model".into(),
                },
            )]
            .into_iter()
            .collect(),
            search: Some(SearchCfg {
                backend: "deepseek".into(),
                endpoint: None,
            }),
        }
    }

    // A successful local DeepSeek search is stored once; replaying its exact
    // action identity returns the stored result and does not call the adapter.
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store
        .set("search/deepseek", "fixture-deepseek-key")
        .unwrap();
    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [{"title": "Replay", "url": "https://example.test/replay", "snippet": "stored"}]
    })]);
    std::fs::write(&cfg_path, serde_json::to_string(&deepseek_doc()).unwrap()).unwrap();
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    wb.creds = store.clone();
    wb.reload_providers();
    wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
        format!("{search_base}/v1/tools/search"),
        store.clone(),
    ));
    wb.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![
            tool_response(vec![(
                "deepseek-search",
                "web_search",
                json!({"query": "replay"}),
            )]),
            text_response("done"),
        ])),
    );
    assert_eq!(
        wb.run_instance("a0", "Search and finish.").unwrap(),
        TurnOutcome::Finished
    );
    search_handle.join().unwrap();
    let request_count = search_reqs.lock().unwrap().len();
    assert_eq!(request_count, 1, "initial successful search sends once");
    let (request_id, tool_call_id, input_json): (i64, String, String) = wb
        .db
        .conn()
        .query_row(
            "SELECT request_id, tool_call_id, input_json FROM tool_actions WHERE tool='web_search' AND state='succeeded' ORDER BY rowid DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let replay_seq = json!([request_id, tool_call_id]).to_string();
    let replayed = wb
        .registry
        .call_with_seq(
            &wb.db,
            &wb.ctx_for("a0", None),
            "web_search",
            serde_json::from_str(&input_json).unwrap(),
            Some(&replay_seq),
        )
        .unwrap();
    assert!(matches!(replayed, crate::tools::CallOutcome::Done(_)));
    assert_eq!(search_reqs.lock().unwrap().len(), 1, "replay must not send");

    // Pending action safety: deny/revoke, remove the search slot, and swap it
    // to another backend all stop before the DeepSeek adapter is reached.
    for case in ["revoked", "removed", "switched"] {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("providers.json");
        let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
        let mut doc = deepseek_doc();
        std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1/tools/search", probe.local_addr().unwrap());
        let store = Arc::new(MemoryStore::default());
        store
            .set("search/deepseek", "fixture-deepseek-key")
            .unwrap();
        let mut wb = active_worker_wb(dir.path());
        wb.creds = store.clone();
        wb.reload_providers();
        wb.websearch = Some(crate::websearch::deepseek_with_endpoint_for_test(
            endpoint, store,
        ));
        wb.register_provider(
            "default",
            Arc::new(crate::provider::ScriptedProvider::new(vec![tool_response(
                vec![("pending-search", "web_search", json!({"query": "pending"}))],
            )])),
        );
        let TurnOutcome::AwaitingPermission(qid) = wb
            .run_instance("a0", "Search pending.")
            .unwrap_or_else(|error| panic!("{case}: {error:?}"))
        else {
            panic!("expected permission card for {case}");
        };
        match case {
            "revoked" => {
                wb.db.conn().execute(
                    "INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('deny-deepseek',?1,'web_search','*','deny','project')",
                    [&wb.project_id],
                ).unwrap();
            }
            "removed" => {
                doc.search = None;
                std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
            }
            "switched" => {
                doc.search = Some(SearchCfg {
                    backend: "custom".into(),
                    endpoint: Some("http://127.0.0.1:9/search".into()),
                });
                std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();
            }
            _ => unreachable!(),
        }
        if case != "revoked" {
            wb.reload_providers();
        }
        let error = wb
            .answer_permission(&qid, true, None, "activation")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("search_route_revoked") || error.contains("stale search route"),
            "{case}: {error}"
        );
        assert!(
            matches!(probe.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "{case} sent a request"
        );
    }
}

/// Real HTTP fixture Test C:
/// Custom Anthropic endpoint with `claude-sonnet-4` and NO proven tool contract falls back
/// to configured local HTTP search and never injects `web_search_20250305`.
#[test]
fn r01_http_fixture_custom_anthropic_claude_name_does_not_prove_native_falls_back_local() {
    let dir = tempfile::tempdir().unwrap();
    let _cfg = crate::provider_config::fixture_path(dir.path().join("providers.json"));
    let store = Arc::new(MemoryStore::default());
    store.set("provider/proxy", "proxy-key").unwrap();

    let (search_base, search_reqs, search_handle) = spawn_http_server(vec![json!({
        "results": [{"title": "Local Hit", "url": "https://example.org", "content": "Snippet"}]
    })]);
    let (model_base, model_reqs, model_handle) = spawn_http_server(vec![
        json!({
            "content": [{"type": "tool_use", "id": "tu1", "name": "web_search", "input": {"query": "test"}}],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        }),
        json!({
            "content": [{"type": "text", "text": "Got local hit."}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 20, "output_tokens": 5}
        }),
    ]);

    let doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "proxy".into(),
            name: "Custom Proxy".into(),
            kind: ProviderKind::Anthropic,
            base_url: model_base,
            models: vec![ModelEntry {
                id: "claude-sonnet-4".into(),
                caps: vec!["tools".into(), "web".into()],
                native_web_search: None,
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "proxy".into(),
                model: "claude-sonnet-4".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "custom".into(),
            endpoint: Some(format!("{search_base}/search")),
        }),
    };
    std::fs::write(
        dir.path().join("providers.json"),
        serde_json::to_string(&doc).unwrap(),
    )
    .unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    wb.creds = store;
    wb.reload_providers();
    let out = wb.run_instance("a0", "Search via custom proxy.").unwrap();
    assert_eq!(out, TurnOutcome::Finished);

    model_handle.join().unwrap();
    search_handle.join().unwrap();

    let mreqs = model_reqs.lock().unwrap();
    let tools = mreqs[0].1["tools"].as_array().unwrap();
    assert!(
        !tools
            .iter()
            .any(|t| t["type"] == ANTHROPIC_WEB_SEARCH_TOOL_VERSION),
        "custom endpoint without proven contract must not inject native web_search_20250305"
    );
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "web_search" && t.get("input_schema").is_some()),
        "custom endpoint without native proof must fall back to local web_search"
    );
    assert_eq!(search_reqs.lock().unwrap().len(), 1);
}

struct CountingSearchBackend {
    name: &'static str,
    calls: Arc<AtomicUsize>,
}

impl crate::websearch::SearchBackend for CountingSearchBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn search(
        &self,
        _query: &str,
        _count: usize,
    ) -> Result<Vec<crate::websearch::SearchHit>, crate::tools::ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![crate::websearch::SearchHit {
            title: "Hit".into(),
            url: "https://example.test".into(),
            snippet: "Body".into(),
        }])
    }
}

struct ScriptedFailThenOk {
    steps: Mutex<VecDeque<Result<ChatResponse, ProviderError>>>,
    sent: Mutex<Vec<ChatRequest>>,
    on_first_fail: Option<Box<dyn Fn() + Send + Sync>>,
}

impl ModelProvider for ScriptedFailThenOk {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.sent.lock().unwrap().push(req.clone());
        let next = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(ProviderError::ScriptExhausted));
        if next.is_err() {
            if let Some(cb) = &self.on_first_fail {
                cb();
            }
        }
        next
    }
}

fn turn_recovery_card(wb: &Workbench) -> crate::cards::QueuedCard {
    crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .into_iter()
        .find(|c| c.payload["sub"] == "model_request" && c.payload["purpose"] == "turn")
        .expect("turn recovery card")
}

/// R01-AC4 & AC5:
/// 1. Provider/model/protocol/search backend change after failed model call -> `search_route_stale` (0 sends).
/// 2. Legacy checkpoint missing `search_route` -> `search_route_binding_missing` (0 sends, never guesses).
/// 3. Project `deny` rule added after native failure -> `search_route_revoked` (0 sends).
#[test]
fn r01_recovery_rejects_stale_config_revoked_admission_and_legacy_missing_binding() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store.set("search/brave", "k-brave").unwrap();

    let official_req = "https://api.anthropic.com/v1/messages";
    let native_doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "anth".into(),
            name: "Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            models: vec![ModelEntry {
                id: "claude-sonnet-4".into(),
                caps: vec!["tools".into(), "web".into()],
                native_web_search: Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Supported,
                    protocol: ProviderKind::Anthropic,
                    endpoint: official_req.into(),
                    fetched_at_ms: 1000,
                    tool_version: None,
                }),
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "anth".into(),
                model: "claude-sonnet-4".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&native_doc).unwrap()).unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.creds = store;
    let first = Arc::new(ScriptedFailThenOk {
        steps: Mutex::new(VecDeque::from([Err(ProviderError::HttpStatus(
            Box::new(ProviderError::Refused("HTTP 401".into())),
            401,
            None,
        ))])),
        sent: Mutex::new(Vec::new()),
        on_first_fail: None,
    });
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Research topic.").is_err());
    assert!(matches!(
        first.sent.lock().unwrap()[0].search_route.as_deref(),
        Some(SearchRoute::Native(_))
    ));
    let card = turn_recovery_card(&wb);

    // 1. Adding a project deny rule revokes Native route on retry (0 sends).
    wb.db
        .conn()
        .execute(
            "INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('deny-ws',?1,'web_search','*','deny','project')",
            [&wb.project_id],
        )
        .unwrap();
    let probe_revoked = Arc::new(ScriptedFailThenOk {
        steps: Mutex::new(VecDeque::from([Ok(text_response("should not send"))])),
        sent: Mutex::new(Vec::new()),
        on_first_fail: None,
    });
    wb.register_provider("default", probe_revoked.clone());
    let err = wb.retry_model_request(&card.id).unwrap_err().to_string();
    assert!(err.contains("search_route_revoked"), "{err}");
    assert_eq!(probe_revoked.sent.lock().unwrap().len(), 0);
    wb.db
        .conn()
        .execute("DELETE FROM permission_rules WHERE id='deny-ws'", [])
        .unwrap();

    // 2. Switching provider/model/protocol makes frozen route stale (0 sends).
    let mut drifted_doc = native_doc.clone();
    drifted_doc.providers[0].kind = ProviderKind::OpenAi;
    std::fs::write(&cfg_path, serde_json::to_string(&drifted_doc).unwrap()).unwrap();
    let probe_stale = Arc::new(ScriptedFailThenOk {
        steps: Mutex::new(VecDeque::from([Ok(text_response("should not send"))])),
        sent: Mutex::new(Vec::new()),
        on_first_fail: None,
    });
    wb.register_provider("default", probe_stale.clone());
    let err_stale = wb.retry_model_request(&card.id).unwrap_err().to_string();
    assert!(err_stale.contains("search_route_stale"), "{err_stale}");
    assert_eq!(probe_stale.sent.lock().unwrap().len(), 0);

    // Restore original doc, then strip `search_route` from checkpoint JSON to simulate legacy data.
    std::fs::write(&cfg_path, serde_json::to_string(&native_doc).unwrap()).unwrap();
    let ckpt_id = card.payload["checkpoint_event_id"].as_i64().unwrap();
    let raw: String = wb
        .db
        .conn()
        .query_row("SELECT payload FROM events WHERE id=?1", [ckpt_id], |r| {
            r.get(0)
        })
        .unwrap();
    let mut payload: Value = wb
        .db
        .hydrate_payload(&wb.project_id, serde_json::from_str(&raw).unwrap());
    payload["checkpoint"]["request"]
        .as_object_mut()
        .unwrap()
        .remove("search_route");
    wb.db
        .conn()
        .execute(
            "UPDATE events SET payload=?1 WHERE id=?2",
            rusqlite::params![payload.to_string(), ckpt_id],
        )
        .unwrap();
    let probe_legacy = Arc::new(ScriptedFailThenOk {
        steps: Mutex::new(VecDeque::from([Ok(text_response("should not send"))])),
        sent: Mutex::new(Vec::new()),
        on_first_fail: None,
    });
    wb.register_provider("default", probe_legacy.clone());
    let err_legacy = wb.retry_model_request(&card.id).unwrap_err().to_string();
    assert!(
        err_legacy.contains("search_route_binding_missing"),
        "{err_legacy}"
    );
    assert_eq!(probe_legacy.sent.lock().unwrap().len(), 0);
}

/// R01-AC4 & AC5:
/// 1. Completed `web_search` action replays stored result with ZERO backend calls (even for legacy row).
/// 2. Pending/authorized `web_search` refuses stale if search backend changed before resume.
/// 3. Revocation (project deny rule added after Ask) is enforced on resume even with frozen binding.
#[test]
fn r01_local_web_search_replay_no_network_stale_refusal_and_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store.set("search/brave", "k-brave").unwrap();

    let mut doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "or".into(),
            name: "OR".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.ai/api/v1".into(),
            models: vec![],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "or".into(),
                model: "gpt-4o".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&doc).unwrap()).unwrap();

    // Case 1: Successful replay never calls backend again (even when search_route is absent/legacy).
    let calls = Arc::new(AtomicUsize::new(0));
    let mut wb = active_worker_wb(dir.path());
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    wb.websearch = Some(Arc::new(CountingSearchBackend {
        name: "stub",
        calls: calls.clone(),
    }));
    let ctx = wb.ctx_for("a0", None);
    let first = wb
        .registry
        .call_with_seq(
            &wb.db,
            &ctx,
            "web_search",
            json!({"query": "rust"}),
            Some("legacy-seq-1"),
        )
        .unwrap();
    assert!(matches!(first, crate::tools::CallOutcome::Done(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Replay same seq -> returns stored Done without touching network/backend!
    let replayed = wb
        .registry
        .call_with_seq(
            &wb.db,
            &ctx,
            "web_search",
            json!({"query": "rust"}),
            Some("legacy-seq-1"),
        )
        .unwrap();
    assert!(matches!(replayed, crate::tools::CallOutcome::Done(_)));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "completed web_search replay must never invoke search backend again"
    );

    // Case 2: Pending web_search (Restricted -> Ask) when search backend changes before approval -> stale!
    let dir2 = tempfile::tempdir().unwrap();
    let cfg_path2 = dir2.path().join("providers.json");
    let _cfg2 = crate::provider_config::fixture_path(cfg_path2.clone());
    std::fs::write(&cfg_path2, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb2 = active_worker_wb(dir2.path());
    wb2.creds = store.clone();
    wb2.reload_providers();
    wb2.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![tool_response(
            vec![("c1", "web_search", json!({"query": "hello"}))],
        )])),
    );
    let outcome = wb2.run_instance("a0", "Search hello.").unwrap();
    let TurnOutcome::AwaitingPermission(qid) = outcome else {
        panic!("expected permission card, got {outcome:?}");
    };
    // Switch search backend from brave to custom while permission card is pending.
    doc.search = Some(SearchCfg {
        backend: "custom".into(),
        endpoint: Some("http://127.0.0.1:9/search".into()),
    });
    std::fs::write(&cfg_path2, serde_json::to_string(&doc).unwrap()).unwrap();
    let err = wb2
        .answer_permission(&qid, true, None, "activation")
        .unwrap_err()
        .to_string();
    assert!(err.contains("stale search route binding"), "{err}");

    // Case 3: Revocation (project deny rule added while pending) blocks resume even if config matches!
    let dir3 = tempfile::tempdir().unwrap();
    let cfg_path3 = dir3.path().join("providers.json");
    let _cfg3 = crate::provider_config::fixture_path(cfg_path3.clone());
    doc.search = Some(SearchCfg {
        backend: "brave".into(),
        endpoint: None,
    });
    std::fs::write(&cfg_path3, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut wb3 = active_worker_wb(dir3.path());
    wb3.creds = store;
    wb3.reload_providers();
    wb3.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![tool_response(
            vec![("c2", "web_search", json!({"query": "revoked/path"}))],
        )])),
    );
    let TurnOutcome::AwaitingPermission(qid3) = wb3.run_instance("a0", "Search revoked.").unwrap()
    else {
        panic!("expected Ask");
    };
    wb3.db
        .conn()
        .execute(
            "INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('deny-local',?1,'web_search','*','deny','project')",
            [&wb3.project_id],
        )
        .unwrap();
    let err3 = wb3
        .answer_permission(&qid3, true, None, "activation")
        .unwrap_err()
        .to_string();
    assert!(
        err3.contains("search_route_revoked") && err3.contains("project deny rule"),
        "frozen binding must not bypass revocation: {err3}"
    );
}

/// R01-AC5: Same-slot subagent switching & concurrent config change during retry.
#[test]
fn r01_subagent_never_inherits_parent_native_route_and_concurrent_retry_detects_drift() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("providers.json");
    let _cfg = crate::provider_config::fixture_path(cfg_path.clone());
    let store = Arc::new(MemoryStore::default());
    store.set("search/brave", "k-brave").unwrap();

    let official_req = "https://api.anthropic.com/v1/messages";
    let native_doc = ProviderDoc {
        providers: vec![ProviderDef {
            id: "anth".into(),
            name: "Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            models: vec![ModelEntry {
                id: "claude-sonnet-4".into(),
                caps: vec!["tools".into(), "web".into()],
                native_web_search: Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Supported,
                    protocol: ProviderKind::Anthropic,
                    endpoint: official_req.into(),
                    fetched_at_ms: 1000,
                    tool_version: None,
                }),
                ..Default::default()
            }],
            enabled: true,
        }],
        slots: [(
            "default".into(),
            SlotBinding {
                provider_id: "anth".into(),
                model: "claude-sonnet-4".into(),
            },
        )]
        .into_iter()
        .collect(),
        search: Some(SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }),
    };
    std::fs::write(&cfg_path, serde_json::to_string(&native_doc).unwrap()).unwrap();

    let mut wb = active_worker_wb(dir.path());
    wb.creds = store.clone();
    wb.set_approval_mode(crate::approval_mode::ApprovalMode::Assisted)
        .unwrap();
    let scripted = Arc::new(crate::provider::ScriptedProvider::new(vec![
        // Parent call 1: dispatches a subagent on the same slot
        tool_response(vec![(
            "sub1",
            "subagent",
            json!({"task": "Investigate docs", "title": "docs"}),
        )]),
        // Child call 1: finishes immediately
        text_response("Child summary"),
        // Parent call 2: finishes
        text_response("Parent done"),
    ]));
    wb.register_provider("default", scripted.clone());
    assert_eq!(
        wb.run_instance("a0", "Dispatch child.").unwrap(),
        TurnOutcome::Finished
    );

    let calls = scripted.recorded();
    assert_eq!(calls.len(), 3);
    // Parent got Native (and omitted local web_search).
    assert!(matches!(
        calls[0].search_route.as_deref(),
        Some(SearchRoute::Native(_))
    ));
    assert!(!calls[0].tools.iter().any(|t| t.name == "web_search"));
    // Subagent on the SAME slot MUST NOT inherit Native -> gets Local (brave) with SubagentRestricted native_status!
    assert!(matches!(
        calls[1].search_route.as_deref(),
        Some(SearchRoute::Local(b))
            if b.backend == "brave"
                && b.native_status == crate::search_route::NativeSearchStatus::SubagentRestricted
    ));
    assert!(calls[1].tools.iter().any(|t| t.name == "web_search"));

    // Concurrent config mutation between attempt 1 transient failure and fast retry -> stream_with_retry aborts stale!
    let cfg_path_clone = cfg_path.clone();
    let mut drifted_doc = native_doc.clone();
    drifted_doc.slots.get_mut("default").unwrap().model = "claude-opus-4".into();
    let mut wb_retry = active_worker_wb(dir.path());
    wb_retry.creds = store;
    let flaky = Arc::new(ScriptedFailThenOk {
        steps: Mutex::new(VecDeque::from([
            Err(ProviderError::Transport("transient blip".into())),
            Ok(text_response("must not send after drift")),
        ])),
        sent: Mutex::new(Vec::new()),
        on_first_fail: Some(Box::new(move || {
            std::fs::write(
                &cfg_path_clone,
                serde_json::to_string(&drifted_doc).unwrap(),
            )
            .unwrap();
        })),
    });
    wb_retry.register_provider("default", flaky.clone());
    let err = wb_retry
        .run_instance("a0", "Concurrent drift.")
        .unwrap_err()
        .to_string();
    assert!(err.contains("search_route_stale"), "{err}");
    assert_eq!(
        flaky.sent.lock().unwrap().len(),
        1,
        "retry must abort before second send after concurrent config mutation"
    );
}
