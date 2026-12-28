//! Wave 3.3B `W33B-DAEMON-AI` offline deterministic regression suite (Contract §7.2).
//!
//! Covers all 5 acceptance test groups:
//! 1. 2A Guardian 3-layer triage end-to-end over live loopback HTTP (`s.is_running == true`):
//!    safe read/test & destructive commands trigger 0 Guardian LLM calls; Layer 3 grey-zone
//!    commands invoke `background_utility_route` (`tools: []`, `max_tokens <= 160`) for Allow,
//!    L1-write-escalate, Escalate, and DenyPolicy with `ToolReceiptPayload::Approval` populated.
//! 2. 2A Fail-Closed Fallback end-to-end: `> 400ms` timeout, malformed JSON, and missing
//!    `background_utility_route` 100% degrade to `FailClosedFallback` + `EscalateNeedsYou`.
//! 3. 2A `PreserveReviewWrites` + `DeleteSession`: parent `CancelTurn` during in-flight Guardian
//!    review still commits `guardian_reviews` with `parent_cancelled = 1`; `DeleteSession`
//!    permanently preserves all `guardian_reviews` rows.
//! 4. 2B `SharedMcpDefinitions` cross-session `Weak` zero-copy sharing (`Arc::ptr_eq`), lazy
//!    reclamation on drop, compact single-line JSON normalization (no false conservative
//!    truncation), and `<= 8_000 B` compaction ceiling.
//! 5. 2B `> 64 KiB` switch to static `[tool_search, mcp_invoke]` (~1.1 KiB L0 prefix with 0-byte
//!    drift across 3 rounds), `tool_search` offline search never waking `Dormant` MCP servers,
//!    monotonic `<= 16` anchoring, `mcp_invoke` rejecting unanchored / denied / invalid calls,
//!    and `McpServerSummary` accurately projecting `lazy_search_active` & `exposed_schema_bytes`.

use hex_core::{
    AutonomyLevel::{L2, L3},
    AutonomyPolicy, CapabilityOverride, CapabilityTarget, GlobalCapabilityEntry,
    MAX_MCP_TOOL_SPEC_BYTES, MAX_MCP_TOTAL_EXPOSURE_BYTES, MAX_SESSION_ANCHORED_MCP_TOOLS,
    McpServerState as CoreMcpState, sha256,
};
use hex_daemon::{
    Error,
    auth::{AppKey, AuthGate, Session},
    mcp::{
        Server, Tool,
        exposure::{
            CatalogToolEntry, ExposureMode, MCP_INVOKE_NAME, SessionMcpExposure,
            SharedMcpDefinitions, TOOL_SEARCH_NAME, is_mcp_meta_tool, lazy_meta_tools,
        },
    },
    store::Store,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    ApprovalReceiptId, AutonomyTier, BackendId, BackendKind, ClientFrame, CommandRequest as C,
    CommandResponse as A, FallbackSlot, FallbackSlotHealth, GuardianReviewSource,
    GuardianVerdictKind, McpServerControlAction, McpServerState, ModelServiceProtocol,
    NeedsYouDetail, NeedsYouEntry, QueryRequest as Q, QueryResponse as R, SafeU64, ServerFrame,
    ServiceDraftInput, ServiceTestMode, ServiceView, SessionId, SessionPermissionMode,
    SessionTarget, Sha256Hex, StreamDeltaEvent, StreamPayload, ToolApprovalId,
    ToolApprovalResolution, ToolPermissionProfile, ToolReceiptPayload, TurnId, WorkspaceScope,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const APP_KEY: [u8; 32] = [42; 32];
static LIVE_DAEMON_LOCK: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let path = parent.join(name);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

struct HostedDaemon {
    socket: PathBuf,
    db_path: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl HostedDaemon {
    fn start(v2_root: &Path, services: HostServices) -> Test<Self> {
        let run = private_dir(v2_root, "run")?;
        let socket = run.join("daemon.sock");
        let db_path = v2_root.join("db/main.sqlite");
        let run_for_thread = run.clone();
        let handle = thread::spawn(move || serve_host(&run_for_thread, APP_KEY, services));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() && Instant::now() < deadline {
            wait_ms(10);
        }
        Ok(Self {
            socket,
            db_path,
            handle: Some(handle),
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Client::connect(&self.socket, &AppKey::new(APP_KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn shutdown(mut self) -> Test {
        let mut c = self.connect()?;
        let _ = c.request(&Request::Shutdown)?;
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for HostedDaemon {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = Client::connect(&self.socket, &AppKey::new(APP_KEY)) {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn accept_http_request(listener: &TcpListener) -> Test<(TcpStream, String, Vec<u8>)> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                wait_ms(5);
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 16_384 {
        let mut b = [0_u8; 1];
        stream.read_exact(&mut b)?;
        header.push(b[0]);
    }
    let headers = String::from_utf8(header)?;
    let content_len = headers
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; content_len];
    if content_len > 0 {
        stream.read_exact(&mut body)?;
    }
    Ok((stream, headers, body))
}

fn accept_http_json(listener: &TcpListener) -> Test<(TcpStream, Value)> {
    let (stream, _, body) = accept_http_request(listener)?;
    Ok((stream, serde_json::from_slice(&body)?))
}

fn assert_no_pending_http(listener: &TcpListener, label: &str) -> Test {
    listener.set_nonblocking(true)?;
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
        Ok(_) => Err(format!("unexpected HTTP connection on {label}").into()),
        Err(e) => Err(e.into()),
    }
}

fn send_sse_tool_call(
    stream: &mut TcpStream,
    call_id: &str,
    name: &str,
    args: &Value,
    prompt_toks: u64,
) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":8}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn send_sse_text(stream: &mut TcpStream, text: &str, prompt_toks: u64) -> Test {
    let chunk = json!({ "choices": [{ "index": 0, "delta": { "content": text } }] });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":6}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn enroll_local_service(
    c: &mut Client,
    listener: &TcpListener,
    name: &str,
    model_id: &str,
) -> Test<(ServiceView, BackendId)> {
    let draft = ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: name.into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: format!("http://{}", listener.local_addr()?),
        local_no_key: true,
    };
    let ServerFrame::CommandAck {
        result: A::ServicePrepared { prepared },
        ..
    } = c.ping(cmd_frame(C::PrepareService {
        draft,
        expected_rev: None,
        target_service_id: None,
    }))?
    else {
        return Err("PrepareService failed".into());
    };
    let draft_id_str = prepared.draft_id.to_string();
    let serve_models = |listener: &TcpListener,
                        model: &str|
     -> Test<JoinHandle<Result<(), String>>> {
        let l = listener.try_clone()?;
        let model = model.to_owned();
        Ok(thread::spawn(move || {
            let (mut io, _, _) = accept_http_request(&l).map_err(|e| e.to_string())?;
            let body = json!({"data": [{"id": model}]}).to_string();
            write!(
                    io,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .map_err(|e| e.to_string())
        }))
    };

    let h1 = serve_models(listener, model_id)?;
    let ServerFrame::CommandAck {
        result: A::ServiceTested { result },
        ..
    } = c.ping(cmd_frame(C::TestService {
        service_or_draft_id: draft_id_str.clone(),
        mode: ServiceTestMode::Catalog,
        model_id: Some(model_id.into()),
    }))?
    else {
        return Err("TestService failed".into());
    };
    h1.join().map_err(|_| "catalog probe thread")??;
    assert!(result.reachable);

    let h2 = serve_models(listener, model_id)?;
    let ServerFrame::QueryResult {
        result: R::ServiceModelPage { .. },
        ..
    } = c.ping(query_frame(Q::FetchServiceModels {
        service_or_draft_id: draft_id_str,
        cursor: None,
    }))?
    else {
        return Err("FetchServiceModels failed".into());
    };
    h2.join().map_err(|_| "catalog fetch thread")??;

    let ServerFrame::CommandAck {
        result: A::ServiceSaved { service },
        ..
    } = c.ping(cmd_frame(C::CreateService {
        command_id: fresh_id().into(),
        draft_id: prepared.draft_id,
        credential_receipt_id: None,
        enabled: true,
    }))?
    else {
        return Err("CreateService failed".into());
    };
    let ServerFrame::QueryResult {
        result: R::BackendList { backends },
        ..
    } = c.ping(query_frame(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    }))?
    else {
        return Err("ListBackends failed".into());
    };
    let backend = backends
        .into_iter()
        .find(|b| b.display_name == name)
        .ok_or("enrolled backend not found")?;
    Ok((service, backend.backend_id))
}

fn configure_bot_with_backend(
    c: &mut Client,
    backend_id: &BackendId,
    model_id: &str,
) -> Test<hex_protocol::BotId> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no bots")?;
    let ServerFrame::CommandAck {
        result: A::FallbackChainSaved { .. },
        ..
    } = c.ping(cmd_frame(C::UpsertFallbackChain {
        chain_id: Some(bot.fallback_chain_id.clone()),
        name: "Guardian test chain".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: model_id.into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    }))?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::BotSaved { bot },
        ..
    } = c.ping(cmd_frame(C::UpsertBot {
        bot_id: Some(bot.bot_id.clone()),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: bot.default_workspace_id,
        capability_overrides: Some(bot.capability_overrides),
        look_around: Some(bot.look_around),
    }))?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test<TurnId> {
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage failed".into());
    };
    Ok(dispatched_turn_ids.remove(0))
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        }))?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for idle".into());
        }
        wait_ms(15);
    }
}

fn wait_for_approval(c: &mut Client, session_id: &SessionId) -> Test<ToolApprovalId> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ServerFrame::QueryResult {
            result: R::NeedsYouList { entries },
            ..
        } = c.ping(query_frame(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        }))?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for entry in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                ..
            } = entry.detail
                && sid == *session_id
            {
                return Ok(approval_id);
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval".into());
        }
        wait_ms(15);
    }
}

fn reject_approval(c: &mut Client, session_id: &SessionId, approval_id: ToolApprovalId) -> Test {
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session_id.clone(),
        approval_id,
        resolution: ToolApprovalResolution::Rejected,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("ResolveToolApproval reject failed".into());
    };
    Ok(())
}

fn last_tool_result(req_body: &Value) -> String {
    req_body["messages"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .and_then(|m| m["content"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn approval_receipts_in_log(db_path: &Path, call_id: &str) -> Test<Vec<ToolReceiptPayload>> {
    let conn = rusqlite::Connection::open(db_path)?;
    let mut stmt = conn.prepare("SELECT body FROM wire_log ORDER BY seq ASC")?;
    let mut out = Vec::new();
    for raw in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let body = raw?;
        if let Ok(StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::ToolEvent { receipt, .. },
        }) = serde_json::from_str::<StreamPayload>(&body)
            && receipt.call_id == call_id
            && let Some(payload @ ToolReceiptPayload::Approval { .. }) = receipt.payload
        {
            out.push(payload);
        }
    }
    Ok(out)
}

type GuardianRow = (String, String, String, String, i64);

fn guardian_rows(db_path: &Path, session_id: &SessionId) -> Test<Vec<GuardianRow>> {
    let conn = rusqlite::Connection::open(db_path)?;
    let mut stmt = conn.prepare(
        "SELECT tool_call_id, source, verdict, risk_note, parent_cancelled \
         FROM guardian_reviews WHERE session_id=? ORDER BY rowid ASC",
    )?;
    let rows = stmt
        .query_map([session_id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn setup_guardian_env(
    tmp: &TempDir,
) -> Test<(
    HostedDaemon,
    Client,
    TcpListener,
    TcpListener,
    SessionId,
    ServiceView,
)> {
    let v2_root = private_dir(tmp.path(), "v2")?;
    let ws = private_dir(tmp.path(), "ws")?;
    let primary = TcpListener::bind("127.0.0.1:0")?;
    let utility = TcpListener::bind("127.0.0.1:0")?;
    let daemon = HostedDaemon::start(&v2_root, HostServices::default())?;
    let mut c = daemon.connect()?;
    let (_, primary_backend) = enroll_local_service(&mut c, &primary, "Primary", "primary-chat")?;
    let (util_svc, _) = enroll_local_service(&mut c, &utility, "GuardianUtil", "guardian-mini")?;
    let ServerFrame::CommandAck {
        result: A::BackgroundUtilityRouteUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetBackgroundUtilityRoute {
        command_id: fresh_id().into(),
        service_id: Some(util_svc.id.clone()),
        model_id: Some("guardian-mini".into()),
    }))?
    else {
        return Err("SetBackgroundUtilityRoute failed".into());
    };
    let bot_id = configure_bot_with_backend(&mut c, &primary_backend, "primary-chat")?;
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    Ok((daemon, c, primary, utility, session.session_id, util_svc))
}

#[test]
fn guardian_triage_layer1_layer2_zero_llm_and_layer3_live_classification() -> Test {
    let _serial = LIVE_DAEMON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new_in("/tmp")?;
    let (daemon, mut c, primary, utility, sid, _) = setup_guardian_env(&tmp)?;

    // Default session mode is L1 ControlledApproval.
    send_msg(&mut c, &sid, "run layered checks")?;

    // 1. Layer 1 safe test command (`cargo check --help` or `git status`): 0 Guardian HTTP calls!
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-l1-safe",
        "run_shell",
        &json!({"command": "git status"}),
        10,
    )?;
    let (mut p_io, body1) = accept_http_json(&primary)?;
    assert_no_pending_http(&utility, "Layer 1 safe read command")?;
    assert!(!last_tool_result(&body1).contains("User denied"));

    // 2. Layer 2 destructive command (`rm -rf ./nonexistent`): 0 Guardian HTTP calls -> NeedsYou!
    send_sse_tool_call(
        &mut p_io,
        "c-l2-dest",
        "run_shell",
        &json!({"command": "rm -rf ./nonexistent"}),
        20,
    )?;
    drop(p_io);
    let aid = wait_for_approval(&mut c, &sid)?;
    assert_no_pending_http(&utility, "Layer 2 destructive command")?;
    let receipts = approval_receipts_in_log(&daemon.db_path, "c-l2-dest")?;
    assert!(receipts.iter().any(|p| matches!(
        p,
        ToolReceiptPayload::Approval {
            guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
            guardian_source: Some(GuardianReviewSource::DeterministicRule),
            guardian_risk_note: Some(note),
            ..
        } if !note.is_empty()
    )));
    reject_approval(&mut c, &sid, aid)?;

    // 3. Layer 3 grey-zone pipeline (`printf 'alpha\nbeta\n' | head -n 1`) while turn is RUNNING!
    // Proves GuardianReviewSession bypasses context/utility.rs::idle() and sends tools: [] + max_tokens <= 160.
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-l3-allow",
        "run_shell",
        &json!({"command": "printf '%s\\n' alpha beta | head -n 1"}),
        30,
    )?;
    let (mut g_io, g_req) = accept_http_json(&utility)?;
    assert!(g_req.get("tools").is_none() || g_req["tools"].as_array().is_some_and(Vec::is_empty));
    assert!(g_req["max_tokens"].as_u64().is_some_and(|n| n <= 160));
    send_sse_text(
        &mut g_io,
        r#"{"verdict":"allow_low_risk","read_only_pipeline":true,"risk_note":"pure stdout pipeline"}"#,
        12,
    )?;
    let (mut p_io, body3) = accept_http_json(&primary)?;
    assert!(
        last_tool_result(&body3).contains("alpha"),
        "expected Layer 3 Guardian auto-allowed stdout, got: {}",
        last_tool_result(&body3)
    );

    // 4. Layer 3 grey-zone EscalateNeedsYou -> NeedsYou with PrewarmedGuardian metadata.
    send_sse_tool_call(
        &mut p_io,
        "c-l3-esc",
        "run_shell",
        &json!({"command": "printf '%s\\n' x | cat"}),
        40,
    )?;
    drop(p_io);
    let (mut g_io, _) = accept_http_json(&utility)?;
    send_sse_text(
        &mut g_io,
        r#"{"verdict":"escalate_needs_you","read_only_pipeline":false,"risk_note":"ambiguous pipe"}"#,
        14,
    )?;
    let aid2 = wait_for_approval(&mut c, &sid)?;
    let receipts2 = approval_receipts_in_log(&daemon.db_path, "c-l3-esc")?;
    assert!(receipts2.iter().any(|p| matches!(
        p,
        ToolReceiptPayload::Approval {
            guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
            guardian_source: Some(GuardianReviewSource::PrewarmedGuardian),
            guardian_risk_note: Some(note),
            ..
        } if note == "ambiguous pipe"
    )));
    reject_approval(&mut c, &sid, aid2)?;

    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_text(&mut p_io, "done", 50)?;
    wait_idle(&mut c, &sid)?;

    let rows = guardian_rows(&daemon.db_path, &sid)?;
    assert!(
        rows.iter()
            .any(|r| r.0 == "c-l2-dest" && r.1 == "deterministic_rule")
    );
    assert!(
        rows.iter()
            .any(|r| r.0 == "c-l3-allow" && r.1 == "prewarmed_guardian" && r.2 == "allow_low_risk")
    );
    assert!(
        rows.iter().any(|r| r.0 == "c-l3-esc"
            && r.1 == "prewarmed_guardian"
            && r.2 == "escalate_needs_you")
    );

    daemon.shutdown()
}

#[test]
fn guardian_fail_closed_on_timeout_corrupt_json_and_missing_route() -> Test {
    let _serial = LIVE_DAEMON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new_in("/tmp")?;
    let (daemon, mut c, primary, utility, sid, _) = setup_guardian_env(&tmp)?;

    send_msg(&mut c, &sid, "test fallbacks")?;

    // 1. >400ms timeout -> FailClosedFallback + EscalateNeedsYou.
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-timeout",
        "run_shell",
        &json!({"command": "printf '%s\\n' slow | head -n 1"}),
        10,
    )?;
    drop(p_io);
    let (g_io, _) = accept_http_json(&utility)?;
    let _stall = thread::spawn(move || {
        wait_ms(520);
        drop(g_io);
    });
    let aid_to = wait_for_approval(&mut c, &sid)?;
    let r_to = approval_receipts_in_log(&daemon.db_path, "c-timeout")?;
    assert!(r_to.iter().any(|p| matches!(
        p,
        ToolReceiptPayload::Approval {
            guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
            guardian_source: Some(GuardianReviewSource::FailClosedFallback),
            ..
        }
    )));
    reject_approval(&mut c, &sid, aid_to)?;

    // 2. Corrupt JSON -> FailClosedFallback + EscalateNeedsYou.
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-corrupt",
        "run_shell",
        &json!({"command": "printf '%s\\n' bad | head -n 1"}),
        20,
    )?;
    drop(p_io);
    let (mut g_io, _) = accept_http_json(&utility)?;
    send_sse_text(&mut g_io, "not-valid-json{{{", 8)?;
    let aid_bad = wait_for_approval(&mut c, &sid)?;
    let r_bad = approval_receipts_in_log(&daemon.db_path, "c-corrupt")?;
    assert!(r_bad.iter().any(|p| matches!(
        p,
        ToolReceiptPayload::Approval {
            guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
            guardian_source: Some(GuardianReviewSource::FailClosedFallback),
            ..
        }
    )));
    reject_approval(&mut c, &sid, aid_bad)?;

    // 3. Missing background_utility_route -> immediate FailClosedFallback + EscalateNeedsYou.
    let ServerFrame::CommandAck {
        result: A::BackgroundUtilityRouteUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetBackgroundUtilityRoute {
        command_id: fresh_id().into(),
        service_id: None,
        model_id: None,
    }))?
    else {
        return Err("clear utility route failed".into());
    };
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-noroute",
        "run_shell",
        &json!({"command": "printf '%s\\n' noroute | head -n 1"}),
        30,
    )?;
    drop(p_io);
    let aid_nr = wait_for_approval(&mut c, &sid)?;
    let r_nr = approval_receipts_in_log(&daemon.db_path, "c-noroute")?;
    assert!(r_nr.iter().any(|p| matches!(
        p,
        ToolReceiptPayload::Approval {
            guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
            guardian_source: Some(GuardianReviewSource::FailClosedFallback),
            ..
        }
    )));
    reject_approval(&mut c, &sid, aid_nr)?;

    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_text(&mut p_io, "fallbacks verified", 40)?;
    wait_idle(&mut c, &sid)?;

    let rows = guardian_rows(&daemon.db_path, &sid)?;
    for id in ["c-timeout", "c-corrupt", "c-noroute"] {
        assert!(
            rows.iter()
                .any(|r| r.0 == id && r.1 == "fail_closed_fallback" && r.2 == "escalate_needs_you")
        );
    }
    daemon.shutdown()
}

#[test]
fn guardian_preserve_review_writes_on_cancel_and_survives_delete_session() -> Test {
    let _serial = LIVE_DAEMON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new_in("/tmp")?;
    let (daemon, mut c, primary, utility, sid, _) = setup_guardian_env(&tmp)?;

    let turn_id = send_msg(&mut c, &sid, "cancel mid-guardian")?;
    let (mut p_io, _) = accept_http_json(&primary)?;
    send_sse_tool_call(
        &mut p_io,
        "c-cancel",
        "run_shell",
        &json!({"command": "printf '%s\\n' cancel-me | head -n 1"}),
        10,
    )?;
    drop(p_io);

    // Wait until Guardian receives the in-flight classification request, then cancel parent turn!
    let (mut g_io, _) = accept_http_json(&utility)?;
    let _ = c.ping(cmd_frame(C::CancelTurn {
        session_id: sid.clone(),
        turn_id,
    }))?;
    // Complete Guardian reply within 400ms budget; PreserveReviewWrites must still persist it!
    send_sse_text(
        &mut g_io,
        r#"{"verdict":"escalate_needs_you","read_only_pipeline":false,"risk_note":"audited after cancel"}"#,
        10,
    )?;
    wait_idle(&mut c, &sid)?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut found_cancelled = false;
    let mut last_rows = Vec::new();
    while Instant::now() < deadline {
        last_rows = guardian_rows(&daemon.db_path, &sid)?;
        if last_rows.iter().any(|r| r.0 == "c-cancel" && r.4 == 1) {
            found_cancelled = true;
            break;
        }
        wait_ms(20);
    }
    assert!(
        found_cancelled,
        "expected PreserveReviewWrites row with parent_cancelled=1, got: {last_rows:?}"
    );

    // DeleteSession must permanently preserve immutable guardian_reviews ledger.
    let ServerFrame::CommandAck {
        result: A::SessionDeleted { .. },
        ..
    } = c.ping(cmd_frame(C::DeleteSession {
        session_id: sid.clone(),
    }))?
    else {
        return Err("DeleteSession failed".into());
    };
    let rows_after_delete = guardian_rows(&daemon.db_path, &sid)?;
    assert!(
        rows_after_delete
            .iter()
            .any(|r| r.0 == "c-cancel" && r.4 == 1),
        "DeleteSession must NEVER delete immutable guardian_reviews rows"
    );
    daemon.shutdown()
}

#[test]
fn mcp_shared_weak_definitions_zero_copy_reclamation_and_compact_single_line() -> Test {
    let defs = SharedMcpDefinitions::default();
    let fp = Sha256Hex::new(sha256(b"server-fp-1").to_hex());

    // Multi-line pretty-printed schema < 8 KiB must be normalized via serde_json::to_string
    // so compact_mcp_tool_spec does NOT conservatively downgrade it to truncated!
    let pretty_schema = serde_json::to_string_pretty(&json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["query"],
        "properties": {
            "query": { "type": "string", "description": "Search query text" },
            "limit": { "type": "integer" }
        }
    }))?;
    assert!(pretty_schema.contains('\n'));

    let s1 = defs.compact_and_intern_str(
        &fp,
        "srv-docs",
        "search_docs",
        "Search docs",
        &pretty_schema,
    )?;
    let s2 = defs.compact_and_intern_str(
        &fp,
        "srv-docs",
        "search_docs",
        "Search docs",
        &pretty_schema,
    )?;
    assert!(
        Arc::ptr_eq(&s1, &s2),
        "cross-session intern must be zero-copy Arc::ptr_eq"
    );
    assert!(
        !s1.truncated,
        "compact single-line normalization must avoid false truncation"
    );
    assert!(s1.serialized_bytes <= MAX_MCP_TOOL_SPEC_BYTES);
    assert_eq!(defs.live_count(), 1);

    // Oversized schema (> 10 KiB) must compact to <= 8_000 B while preserving original schema_sha256.
    let huge = json!({
        "type": "object",
        "properties": { "blob": { "type": "string", "description": "x".repeat(10_500) } }
    });
    let huge_str = serde_json::to_string(&huge)?;
    let big = defs.compact_and_intern_str(&fp, "srv-docs", "huge_tool", "Big schema", &huge_str)?;
    assert!(big.truncated);
    assert!(big.serialized_bytes <= MAX_MCP_TOOL_SPEC_BYTES);
    assert_eq!(big.schema_sha256, sha256(huge_str.as_bytes()));
    assert_eq!(defs.live_count(), 2);

    // Dropping all Arc handles drops live_count to 0; next intern lazily reclaims expired Weak entries.
    drop(s1);
    drop(s2);
    drop(big);
    assert_eq!(defs.live_count(), 0);
    let fresh =
        defs.compact_and_intern_str(&fp, "srv-docs", "tiny_tool", "Tiny", r#"{"type":"object"}"#)?;
    assert_eq!(
        defs.map_len(),
        1,
        "dead Weak entries must be lazily pruned on insert"
    );
    drop(fresh);
    assert_eq!(defs.prune_dead(), 0);
    Ok(())
}

fn serialize_l0_tools(defs: &[hex_agent::ToolDefinition]) -> Test<Vec<u8>> {
    let items: Vec<Value> = defs
        .iter()
        .map(|t| json!({"name": t.name, "schema": t.schema}))
        .collect();
    Ok(serde_json::to_vec(&items)?)
}

fn make_large_tool_schema(tag: &str, pad_bytes: usize) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["id"],
        "properties": {
            "id": { "type": "string", "description": format!("target-{tag}-{}", "p".repeat(pad_bytes)) }
        }
    })
}

fn test_auth() -> Test<(AuthGate, Session)> {
    let gate = AuthGate::new([19; 32]);
    let ch = gate.challenge()?;
    let proof = AppKey::new([19; 32]).prove(ch.bytes());
    let s = gate.accept(ch, &proof)?;
    Ok((gate, s))
}

#[test]
fn mcp_lazy_search_static_l0_prefix_dormant_preservation_and_summary_projection() -> Test {
    // Part A: Pure exposure state machine + real Dormant MCP Client check.
    let d = TempDir::new_in("/tmp")?;
    let store = Store::open(d.path())?;
    let (gate, auth_session) = test_auth()?;
    let server_cfg = Server {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-I".into(),
            "-u".into(),
            "-c".into(),
            "import sys; sys.exit(99)".into(),
        ],
        workspace: None,
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 64 * 1024 * 1024,
        credential: None,
    };
    let mcp_client = store.mcp(&gate, &auth_session, &server_cfg)?;
    let defs = store.shared_mcp_definitions();
    let fp = Sha256Hex::new(sha256(b"lazy-server-fp").to_hex());

    let mut catalog = Vec::new();
    let mut globals = vec![GlobalCapabilityEntry {
        target: CapabilityTarget::McpServer {
            server_name: "srv-big".into(),
        },
        enabled: true,
        available: true,
    }];
    let mut cached_tools = Vec::new();
    for i in 0..20 {
        let name = format!("query_records_{i:02}");
        let desc = format!("Query enterprise records bucket {i:02}");
        let schema = make_large_tool_schema(&name, 5_500);
        let schema_str = serde_json::to_string(&schema)?;
        cached_tools.push(Tool {
            name: name.clone(),
            description: desc.clone(),
            schema_sha256: sha256(schema_str.as_bytes()).to_hex(),
            minimum_tier: 1,
        });
        let spec = defs.compact_and_intern_str(&fp, "srv-big", &name, &desc, &schema_str)?;
        assert!(!spec.truncated);
        catalog.push(CatalogToolEntry {
            spec,
            minimum_autonomy: AutonomyTier::L1,
        });
        globals.push(GlobalCapabilityEntry {
            target: CapabilityTarget::McpTool {
                server_name: "srv-big".into(),
                tool_name: name,
            },
            enabled: true,
            available: true,
        });
    }
    mcp_client.cache(cached_tools.clone())?;
    assert_eq!(mcp_client.state()?, CoreMcpState::Dormant);
    assert_eq!(mcp_client.pid()?, None);

    let mut exposure = SessionMcpExposure::from_catalog(catalog);
    assert!(exposure.total_bytes() > MAX_MCP_TOTAL_EXPOSURE_BYTES);
    assert!(exposure.is_lazy_search_active());
    assert_eq!(exposure.mode(), &ExposureMode::LazySearch);
    assert!(is_mcp_meta_tool(TOOL_SEARCH_NAME) && is_mcp_meta_tool(MCP_INVOKE_NAME));

    // Verify L0 prefix is strictly [tool_search, mcp_invoke] (~1.1 KiB) with 0-byte drift across 3 rounds!
    let r0_bytes = serialize_l0_tools(&exposure.l0_tool_definitions())?;
    assert!(
        r0_bytes.len() <= 1_400,
        "lazy L0 meta-tools too large: {}",
        r0_bytes.len()
    );
    assert_eq!(r0_bytes, serialize_l0_tools(&lazy_meta_tools())?);

    let overrides = BTreeMap::new();
    // Unanchored tool MUST be rejected before waking Dormant server!
    assert!(matches!(
        exposure.authorize_invoke(
            "srv-big",
            "query_records_00",
            &json!({"id": "1"}),
            &globals,
            &overrides
        ),
        Err(Error::Denied)
    ));
    assert_eq!(mcp_client.state()?, CoreMcpState::Dormant);

    // Round 1, 2, 3: search & anchor new tools; L0 prefix stays 100% byte-identical and server stays Dormant!
    for round in 0..3 {
        let q = format!("query_records_{:02}", round * 3);
        let hits = exposure.search(&q, Some(5));
        assert!(!hits.is_empty() && hits.len() <= 5);
        assert!(SessionMcpExposure::format_search_result_json(&hits).starts_with('['));
        let rx_bytes = serialize_l0_tools(&exposure.l0_tool_definitions())?;
        assert_eq!(
            rx_bytes, r0_bytes,
            "L0 KV cache prefix drifted on round {round}"
        );
        assert_eq!(mcp_client.state()?, CoreMcpState::Dormant);
        assert_eq!(mcp_client.pid()?, None);
    }

    // Anchored tool passes authorize_invoke with valid args, rejects missing required field & ForceDisable!
    let auth_ok = exposure.authorize_invoke(
        "srv-big",
        "query_records_00",
        &json!({"id": "rec-1"}),
        &globals,
        &overrides,
    )?;
    assert_eq!(auth_ok.spec.tool_name, "query_records_00");
    assert!(matches!(
        exposure.authorize_invoke(
            "srv-big",
            "query_records_00",
            &json!({}),
            &globals,
            &overrides
        ),
        Err(Error::Invalid)
    ));
    let mut denied_overrides = BTreeMap::new();
    denied_overrides.insert(
        CapabilityTarget::McpTool {
            server_name: "srv-big".into(),
            tool_name: "query_records_00".into(),
        },
        CapabilityOverride::ForceDisable,
    );
    assert!(matches!(
        exposure.authorize_invoke(
            "srv-big",
            "query_records_00",
            &json!({"id": "rec-1"}),
            &globals,
            &denied_overrides,
        ),
        Err(Error::Denied)
    ));

    // Monotonic anchor cap <= MAX_SESSION_ANCHORED_MCP_TOOLS (16) and order preserved.
    let first_anchored = exposure.anchored()[0].tool_name.clone();
    for i in 0..20 {
        let _ = exposure.search(&format!("query_records_{i:02}"), Some(5));
    }
    assert_eq!(exposure.anchored().len(), MAX_SESSION_ANCHORED_MCP_TOOLS);
    assert_eq!(exposure.anchored()[0].tool_name, first_anchored);

    // Part B: End-to-end wire projection on McpServerSummary via ListMcpServers & ControlMcpServer.
    let wire_tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(wire_tmp.path(), "v2")?;
    let mut host =
        HostServices::default().with_mcp("heavy-mcp", server_cfg, cached_tools.clone())?;
    for tool in &cached_tools {
        let schema_str = serde_json::to_string(&make_large_tool_schema(&tool.name, 5_500))?;
        host = host.with_mcp_schema("heavy-mcp", &tool.name, &schema_str)?;
    }
    let daemon = HostedDaemon::start(&v2_root, host)?;
    let mut c = daemon.connect()?;

    // Before Enable: exposed_schema_bytes is projected (> 64 KiB), lazy_search_active is false, Dormant.
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers failed".into());
    };
    assert_eq!(servers.len(), 1);
    let srv = &servers[0];
    assert!(!srv.enabled);
    assert!(!srv.lazy_search_active);
    assert!(
        srv.exposed_schema_bytes
            .is_some_and(|b| b.get() as usize > MAX_MCP_TOTAL_EXPOSURE_BYTES)
    );
    assert_eq!(srv.state, McpServerState::Dormant);
    assert_eq!(srv.spawn_count, SafeU64::ZERO);

    // Enable -> lazy_search_active immediately flips to true while server stays Dormant (0 spawns)!
    let ServerFrame::CommandAck {
        result: A::McpServerUpdated {
            server: enabled_srv,
        },
        ..
    } = c.ping(cmd_frame(C::ControlMcpServer {
        server_id: srv.server_id.clone(),
        action: McpServerControlAction::Enable { secret_ref: None },
    }))?
    else {
        return Err("ControlMcpServer Enable failed".into());
    };
    assert!(enabled_srv.enabled);
    assert!(enabled_srv.lazy_search_active);
    assert!(
        enabled_srv
            .exposed_schema_bytes
            .is_some_and(|b| b.get() as usize > MAX_MCP_TOTAL_EXPOSURE_BYTES)
    );
    assert_eq!(enabled_srv.state, McpServerState::Dormant);
    assert_eq!(enabled_srv.spawn_count, SafeU64::ZERO);

    // Confirm ListMcpServers agrees with ControlMcpServer projection.
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: after },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers after enable failed".into());
    };
    assert!(after[0].lazy_search_active);
    assert_eq!(
        after[0].exposed_schema_bytes,
        enabled_srv.exposed_schema_bytes
    );
    assert_eq!(after[0].state, McpServerState::Dormant);

    daemon.shutdown()
}

fn make_stdio_mcp_server(
    workspace: Option<hex_core::WorkspaceScopeId>,
    marker: &Path,
) -> Test<Server> {
    let script = r#"import sys,json,os
if len(sys.argv)>1:
 with open(sys.argv[1],"w") as f: f.write(str(os.getpid()))
for line in sys.stdin:
 q=json.loads(line)
 m=q.get("method")
 if m=="initialize":
  v=dict(protocolVersion="2025-03-26",capabilities=dict(tools={}),serverInfo=dict(name="lazy-mcp",version="1"))
 elif m=="tools/list":
  v=dict(tools=[])
 elif m=="tools/call":
  p=q["params"]
  v=dict(ok=True,tool=p["name"],args=p["arguments"])
 else:
  continue
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=v)),flush=True)
"#;
    Ok(Server {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-I".into(),
            "-u".into(),
            "-c".into(),
            script.into(),
            marker.to_str().ok_or("marker path")?.into(),
        ],
        workspace,
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 128 * 1024 * 1024,
        credential: None,
    })
}

type ToolSchemas = (Vec<Tool>, Vec<(String, String)>);

fn build_mcp_tools(prefix: &str, count: usize, pad_bytes: usize) -> Test<ToolSchemas> {
    let mut tools = Vec::with_capacity(count);
    let mut schemas = Vec::with_capacity(count);
    for i in 0..count {
        let name = format!("{prefix}_{i:02}");
        let desc = format!("Search and fetch {prefix} dataset item {i:02}");
        let schema_str = serde_json::to_string(&make_large_tool_schema(&name, pad_bytes))?;
        tools.push(Tool {
            name: name.clone(),
            description: desc,
            schema_sha256: sha256(schema_str.as_bytes()).to_hex(),
            minimum_tier: 0,
        });
        schemas.push((name, schema_str));
    }
    Ok((tools, schemas))
}

#[test]
fn mcp_live_direct_llm_lazy_meta_tools_cross_scope_64kib_and_dormant_invoke() -> Test {
    let _serial = LIVE_DAEMON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let ws = private_dir(tmp.path(), "ws")?;
    let global_marker = tmp.path().join("global.spawned");
    let ws_marker = tmp.path().join("ws.spawned");

    let core_ws_scope = hex_daemon::memory::WorkspaceScope::resolve(Some(&ws))?
        .id()
        .map(|s| -> Test<_> {
            Ok(hex_core::WorkspaceScopeId::from_digest(
                s.split_once('-')
                    .ok_or("scope id")?
                    .1
                    .parse()
                    .map_err(|_| "scope digest")?,
            ))
        })
        .transpose()?
        .ok_or("missing workspace scope")?;

    // Global ~40 KiB (8 x ~5 KiB) + Workspace ~35 KiB (7 x ~5 KiB) = ~75 KiB > 64 KiB.
    let (global_tools, global_schemas) = build_mcp_tools("global_tool", 8, 4_800)?;
    let (ws_tools, ws_schemas) = build_mcp_tools("ws_tool", 7, 4_800)?;

    let mut host = HostServices::default()
        .with_mcp(
            "global-mcp",
            make_stdio_mcp_server(None, &global_marker)?,
            global_tools,
        )?
        .with_mcp(
            "ws-mcp",
            make_stdio_mcp_server(Some(core_ws_scope), &ws_marker)?,
            ws_tools,
        )?;
    for (name, schema) in &global_schemas {
        host = host.with_mcp_schema("global-mcp", name, schema)?;
    }
    for (name, schema) in &ws_schemas {
        host = host.with_mcp_schema("ws-mcp", name, schema)?;
    }

    let primary = TcpListener::bind("127.0.0.1:0")?;
    let daemon = HostedDaemon::start(&v2_root, host)?;
    let mut c = daemon.connect()?;
    let (_, primary_backend) = enroll_local_service(&mut c, &primary, "PrimaryMcp", "mcp-chat")?;
    let bot_id = configure_bot_with_backend(&mut c, &primary_backend, "mcp-chat")?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let proto_ws_scope = scope
        .scope_id()
        .cloned()
        .ok_or("bound workspace scope_id missing")?;

    // List and enable global server (~40 KiB <= 64 KiB -> lazy_search_active == false).
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: g_list },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers(None) failed".into());
    };
    assert_eq!(g_list.len(), 1);
    let global_id = g_list[0].server_id.clone();
    let ServerFrame::CommandAck {
        result: A::McpServerUpdated { server: g_enabled },
        ..
    } = c.ping(cmd_frame(C::ControlMcpServer {
        server_id: global_id.clone(),
        action: McpServerControlAction::Enable { secret_ref: None },
    }))?
    else {
        return Err("Enable global MCP failed".into());
    };
    let g_bytes = g_enabled
        .exposed_schema_bytes
        .ok_or("global exposed_schema_bytes")?
        .get() as usize;
    assert!(
        (35_000..=MAX_MCP_TOTAL_EXPOSURE_BYTES).contains(&g_bytes),
        "global bytes expected ~40 KiB, got {g_bytes}"
    );
    assert!(
        !g_enabled.lazy_search_active,
        "40 KiB global alone must not activate lazy search"
    );

    // List and enable workspace server (~35 KiB); combined 40 KiB + 35 KiB = 75 KiB > 64 KiB -> lazy_search_active == true!
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: w_list },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: Some(proto_ws_scope.clone()),
    }))?
    else {
        return Err("ListMcpServers(ws) failed".into());
    };
    assert_eq!(w_list.len(), 1);
    let ws_id = w_list[0].server_id.clone();
    let ServerFrame::CommandAck {
        result: A::McpServerUpdated { server: w_enabled },
        ..
    } = c.ping(cmd_frame(C::ControlMcpServer {
        server_id: ws_id.clone(),
        action: McpServerControlAction::Enable { secret_ref: None },
    }))?
    else {
        return Err("Enable workspace MCP failed".into());
    };
    let w_bytes = w_enabled
        .exposed_schema_bytes
        .ok_or("ws exposed_schema_bytes")?
        .get() as usize;
    assert!(
        (30_000..=MAX_MCP_TOTAL_EXPOSURE_BYTES).contains(&w_bytes),
        "workspace bytes expected ~35 KiB, got {w_bytes}"
    );
    assert!(g_bytes + w_bytes > MAX_MCP_TOTAL_EXPOSURE_BYTES);
    assert!(
        w_enabled.lazy_search_active,
        "global 40 KiB + workspace 35 KiB > 64 KiB must set lazy_search_active == true"
    );

    // Re-query ListMcpServers(Some(ws)) to verify cross-scope summation on read path too.
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: w_after },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: Some(proto_ws_scope.clone()),
    }))?
    else {
        return Err("ListMcpServers(ws) re-check failed".into());
    };
    assert!(w_after[0].lazy_search_active);
    assert_eq!(w_after[0].state, McpServerState::Dormant);
    assert_eq!(w_after[0].spawn_count, SafeU64::ZERO);

    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };

    // Start real DirectLlm multi-round turn exercising [tool_search, mcp_invoke].
    send_msg(&mut c, &session.session_id, "use lazy mcp tools")?;

    // Round 0: verify static L0 tools include [tool_search, mcp_invoke] and NOT 75 KiB MCP schemas.
    let (mut p0, req0) = accept_http_json(&primary).map_err(|e| format!("round0: {e}"))?;
    let tools_r0 = serde_json::to_vec(&req0["tools"])?;
    let tool_names: Vec<&str> = req0["tools"]
        .as_array()
        .ok_or("tools array missing")?
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(tool_names.contains(&TOOL_SEARCH_NAME));
    assert!(tool_names.contains(&MCP_INVOKE_NAME));
    assert!(!tool_names.iter().any(|n| n.contains("ws_tool_")));
    assert!(!tool_names.iter().any(|n| n.contains("global_tool_")));

    // Attempt UNANCHORED mcp_invoke -> must be rejected without waking Dormant server!
    let ws_alias = format!("mcp-{}", &ws_id.as_str()[..16]);
    send_sse_tool_call(
        &mut p0,
        "mcp-unanchored",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": ws_alias,
            "tool_name": "ws_tool_02",
            "arguments": { "id": "early" }
        }),
        200,
    )?;

    // Round 1: 0-byte L0 tools[] prefix drift, unanchored rejection in L3, both servers still Dormant.
    let (mut p1, req1) = accept_http_json(&primary).map_err(|e| format!("round1: {e}"))?;
    let tools_r1 = serde_json::to_vec(&req1["tools"])?;
    assert_eq!(tools_r1, tools_r0, "L0 tools[] prefix drifted on round 1");
    let r1_res = last_tool_result(&req1);
    assert!(
        r1_res.contains("denied") && r1_res.contains("not anchored"),
        "expected unanchored denial, got: {r1_res}"
    );
    assert!(
        !ws_marker.exists(),
        "unanchored invoke must NOT wake workspace MCP"
    );
    assert!(!global_marker.exists(), "global MCP must remain Dormant");

    // Call tool_search -> pure in-memory search anchors ws_tool_02 without waking Dormant server!
    send_sse_tool_call(
        &mut p1,
        "mcp-search",
        TOOL_SEARCH_NAME,
        &json!({ "query": "ws_tool_02", "limit": 3 }),
        240,
    )?;

    // Round 2: 0-byte L0 tools[] prefix drift, search spec returned in L3, server STILL Dormant!
    let (mut p2, req2) = accept_http_json(&primary).map_err(|e| format!("round2: {e}"))?;
    let tools_r2 = serde_json::to_vec(&req2["tools"])?;
    assert_eq!(tools_r2, tools_r0, "L0 tools[] prefix drifted on round 2");
    let r2_res = last_tool_result(&req2);
    assert!(
        r2_res.contains("ws_tool_02"),
        "tool_search must return compacted ws_tool_02 spec, got: {r2_res}"
    );
    let search_hits: Vec<Value> = serde_json::from_str(&r2_res)?;
    let discovered_sid = search_hits
        .iter()
        .find(|h| h["tool_name"].as_str() == Some("ws_tool_02"))
        .and_then(|h| h["server_id"].as_str())
        .ok_or("ws_tool_02 server_id missing from tool_search result")?
        .to_owned();
    assert!(
        !ws_marker.exists(),
        "tool_search must NEVER wake Dormant MCP server"
    );
    assert!(!global_marker.exists(), "global MCP must remain Dormant");

    // Now call ANCHORED mcp_invoke using the server_id returned by tool_search -> lazily spawns ws-mcp!
    send_sse_tool_call(
        &mut p2,
        "mcp-anchored-call",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": discovered_sid,
            "tool_name": "ws_tool_02",
            "arguments": { "id": "rec-42" }
        }),
        290,
    )?;

    // Round 3: 0-byte L0 tools[] prefix drift, real stdio tool result returned in L3, ws-mcp spawned once.
    let (mut p3, req3) = accept_http_json(&primary).map_err(|e| format!("round3: {e}"))?;
    let tools_r3 = serde_json::to_vec(&req3["tools"])?;
    assert_eq!(tools_r3, tools_r0, "L0 tools[] prefix drifted on round 3");
    let r3_res = last_tool_result(&req3);
    assert!(
        r3_res.contains("ws_tool_02") && r3_res.contains("rec-42"),
        "expected real stdio MCP response, got: {r3_res}"
    );
    assert!(
        ws_marker.exists(),
        "authorized mcp_invoke must lazily wake ws-mcp"
    );
    assert!(
        !global_marker.exists(),
        "untouched global MCP must stay Dormant"
    );
    send_sse_text(&mut p3, "MCP lazy invoke complete.", 340)?;

    wait_idle(&mut c, &session.session_id)?;

    // Verify spawn counts on wire projection: ws-mcp == 1, global-mcp == 0 (Dormant).
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: w_final },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: Some(proto_ws_scope),
    }))?
    else {
        return Err("ListMcpServers(ws) final failed".into());
    };
    assert_eq!(w_final[0].spawn_count, SafeU64::new(1)?);
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: g_final },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers(None) final failed".into());
    };
    assert_eq!(g_final[0].spawn_count, SafeU64::ZERO);
    assert_eq!(g_final[0].state, McpServerState::Dormant);

    daemon.shutdown()
}

fn wait_for_approval_entry(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<(ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ServerFrame::QueryResult {
            result: R::NeedsYouList { entries },
            ..
        } = c.ping(query_frame(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        }))?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for entry in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                ..
            } = &entry.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), entry));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval entry".into());
        }
        wait_ms(15);
    }
}

fn attest_tool_approval(
    c: &mut Client,
    session_id: &SessionId,
    approval_id: &ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test<ApprovalReceiptId> {
    let kind = "ResolveToolApproval";
    let resource_digest = *sha256(&serde_json::to_vec(entry)?).as_bytes();
    let decision_digest = *sha256(&serde_json::to_vec(&(
        kind,
        session_id,
        approval_id,
        resolution,
        None::<&str>,
    ))?)
    .as_bytes();
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: approval_id.to_string(),
        resource_digest,
        expected_rev_or_pin: entry.rev.get().to_string(),
        decision_digest,
    })?
    else {
        return Err("AttestHumanApproval failed".into());
    };
    Ok(id.to_string().into())
}

fn set_session_mode(c: &mut Client, session_id: &SessionId, mode: SessionPermissionMode) -> Test {
    let ServerFrame::CommandAck {
        result: A::SessionPermissionModeUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("SetSessionPermissionMode failed".into());
    };
    Ok(())
}

#[test]
fn mcp_invoke_enforces_autonomy_gating_readonly_deny_and_approval_before_wake() -> Test {
    let _serial = LIVE_DAEMON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new_in("/tmp")?;
    let v2_root = private_dir(tmp.path(), "v2")?;
    let marker = tmp.path().join("gated.spawned");

    // 15 tools x ~5 KiB = ~75 KiB > 64 KiB on global scope with mixed L0/L1/L2 tiers.
    let mut tools = Vec::new();
    let mut schemas = Vec::new();
    for (name, desc, tier) in [
        ("gated_ro_00", "Read-only special_target lookup tool", 0u8),
        ("gated_write_01", "Workspace write special_target tool", 1u8),
        (
            "gated_ext_02",
            "External side-effect special_target tool",
            2u8,
        ),
    ] {
        let schema_str = serde_json::to_string(&make_large_tool_schema(name, 4_800))?;
        tools.push(Tool {
            name: name.into(),
            description: desc.into(),
            schema_sha256: sha256(schema_str.as_bytes()).to_hex(),
            minimum_tier: tier,
        });
        schemas.push((name.to_owned(), schema_str));
    }
    for i in 3..15 {
        let name = format!("filler_pad_{i:02}");
        let schema_str = serde_json::to_string(&make_large_tool_schema(&name, 4_800))?;
        tools.push(Tool {
            name: name.clone(),
            description: format!("Filler catalog bucket {i:02}"),
            schema_sha256: sha256(schema_str.as_bytes()).to_hex(),
            minimum_tier: 0,
        });
        schemas.push((name, schema_str));
    }

    let mut host = HostServices::default().with_mcp(
        "gated-mcp",
        make_stdio_mcp_server(None, &marker)?,
        tools,
    )?;
    for (name, schema) in &schemas {
        host = host.with_mcp_schema("gated-mcp", name, schema)?;
    }

    let primary = TcpListener::bind("127.0.0.1:0")?;
    let daemon = HostedDaemon::start(&v2_root, host)?;
    let mut c = daemon.connect()?;
    let (_, primary_backend) = enroll_local_service(&mut c, &primary, "GatedMcp", "gated-chat")?;
    let bot_id = configure_bot_with_backend(&mut c, &primary_backend, "gated-chat")?;

    let ServerFrame::QueryResult {
        result: R::McpServerList { servers },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers failed".into());
    };
    let srv_id = servers[0].server_id.clone();
    let ServerFrame::CommandAck {
        result: A::McpServerUpdated { server: enabled },
        ..
    } = c.ping(cmd_frame(C::ControlMcpServer {
        server_id: srv_id.clone(),
        action: McpServerControlAction::Enable { secret_ref: None },
    }))?
    else {
        return Err("Enable gated-mcp failed".into());
    };
    assert!(enabled.lazy_search_active);
    assert_eq!(enabled.state, McpServerState::Dormant);
    assert_eq!(enabled.spawn_count, SafeU64::ZERO);

    // Unbound global session verifies Option<WorkspaceScopeId> / Option<generation> approvals.
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 1. ReadOnlyPlan (L0): anchored L1 & L2 tools deterministically denied + guardian_reviews + 0 wake!
    set_session_mode(&mut c, &sid, SessionPermissionMode::ReadOnlyPlan)?;
    send_msg(&mut c, &sid, "test read-only mcp gating")?;

    let (mut p0, _) = accept_http_json(&primary).map_err(|e| format!("ro-r0: {e}"))?;
    send_sse_tool_call(
        &mut p0,
        "ro-search",
        TOOL_SEARCH_NAME,
        &json!({ "query": "special_target", "limit": 5 }),
        120,
    )?;

    let (mut p1, req1) = accept_http_json(&primary).map_err(|e| format!("ro-r1: {e}"))?;
    let hits: Vec<Value> = serde_json::from_str(&last_tool_result(&req1))?;
    let safe_sid = hits
        .iter()
        .find(|h| h["tool_name"].as_str() == Some("gated_write_01"))
        .and_then(|h| h["server_id"].as_str())
        .ok_or("gated_write_01 missing from search hits")?
        .to_owned();
    assert!(!marker.exists(), "tool_search must not wake Dormant server");

    send_sse_tool_call(
        &mut p1,
        "ro-deny-l1",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": safe_sid,
            "tool_name": "gated_write_01",
            "arguments": { "id": "w1" }
        }),
        160,
    )?;

    let (mut p2, req2) = accept_http_json(&primary).map_err(|e| format!("ro-r2: {e}"))?;
    let res_l1 = last_tool_result(&req2);
    assert!(
        res_l1.contains("Denied by read-only autonomy policy"),
        "L1 tool in ReadOnlyPlan must be denied, got: {res_l1}"
    );
    assert!(
        !marker.exists(),
        "denied L1 invoke must not wake Dormant server"
    );

    send_sse_tool_call(
        &mut p2,
        "ro-deny-l2",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": safe_sid,
            "tool_name": "gated_ext_02",
            "arguments": { "id": "e1" }
        }),
        200,
    )?;

    let (mut p3, req3) = accept_http_json(&primary).map_err(|e| format!("ro-r3: {e}"))?;
    let res_l2 = last_tool_result(&req3);
    assert!(
        res_l2.contains("Denied by read-only autonomy policy"),
        "L2 tool in ReadOnlyPlan must be denied, got: {res_l2}"
    );
    assert!(
        !marker.exists(),
        "denied L2 invoke must not wake Dormant server"
    );
    send_sse_text(&mut p3, "read-only denials confirmed", 230)?;
    wait_idle(&mut c, &sid)?;

    let rows_ro = guardian_rows(&daemon.db_path, &sid)?;
    assert!(
        rows_ro
            .iter()
            .any(|r| r.0 == "ro-deny-l1" && r.1 == "deterministic_rule" && r.2 == "deny_policy"),
        "missing deny_policy audit row for ro-deny-l1: {rows_ro:?}"
    );
    assert!(
        rows_ro
            .iter()
            .any(|r| r.0 == "ro-deny-l2" && r.1 == "deterministic_rule" && r.2 == "deny_policy"),
        "missing deny_policy audit row for ro-deny-l2: {rows_ro:?}"
    );
    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: after_ro },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers after ReadOnlyPlan failed".into());
    };
    assert_eq!(after_ro[0].spawn_count, SafeU64::ZERO);
    assert_eq!(after_ro[0].state, McpServerState::Dormant);

    // A registered L0 tool still requires a binding and a non-plan session.
    let ws = private_dir(tmp.path(), "gated-repo")?.canonicalize()?;
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session: bound },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: session.target,
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("bound session missing".into());
    };
    for (id, mode, call_id) in [
        (
            &sid,
            SessionPermissionMode::ControlledApproval,
            "unbound-deny-l0",
        ),
        (
            &bound.session_id,
            SessionPermissionMode::ReadOnlyPlan,
            "plan-deny-l0",
        ),
    ] {
        set_session_mode(&mut c, id, mode)?;
        send_msg(&mut c, id, "try registered tool")?;
        let (mut search, _) = accept_http_json(&primary)?;
        send_sse_tool_call(
            &mut search,
            "anchor",
            TOOL_SEARCH_NAME,
            &json!({"query":"special_target","limit":5}),
            120,
        )?;
        let (mut invoke, req) = accept_http_json(&primary)?;
        let hits: Vec<Value> = serde_json::from_str(&last_tool_result(&req))?;
        for name in ["gated_ro_00", "gated_write_01", "gated_ext_02"] {
            assert!(
                hits.iter()
                    .any(|hit| hit["server_id"] == safe_sid && hit["tool_name"] == name)
            );
        }
        send_sse_tool_call(
            &mut invoke,
            call_id,
            MCP_INVOKE_NAME,
            &json!({
                "server_id":safe_sid,"tool_name":"gated_ro_00","arguments":{"id":"forbidden"}
            }),
            160,
        )?;
        let (mut end, req) = accept_http_json(&primary)?;
        assert!(last_tool_result(&req).contains("Denied"));
        send_sse_text(&mut end, "blocked", 180)?;
        wait_idle(&mut c, id)?;
        assert!(
            guardian_rows(&daemon.db_path, id)?
                .iter()
                .any(|r| r.0 == call_id && r.1 == "deterministic_rule" && r.2 == "deny_policy")
        );
        assert!(!marker.exists());
        let ServerFrame::QueryResult {
            result: R::McpServerList { servers },
            ..
        } = c.ping(query_frame(Q::ListMcpServers {
            workspace_scope_id: None,
        }))?
        else {
            return Err("no server list".into());
        };
        assert_eq!(servers[0].spawn_count, SafeU64::ZERO);
        assert_eq!(servers[0].state, McpServerState::Dormant);
    }
    let sid = bound.session_id;

    // 2. ControlledApproval (L1): L1/L2 suspend for ToolApproval (0 wake before/after reject),
    //    L2 requires host_approval_receipt_id, approved L2 lazily wakes server, L0 auto-allows!
    set_session_mode(&mut c, &sid, SessionPermissionMode::ControlledApproval)?;
    send_msg(&mut c, &sid, "test controlled approval mcp gating")?;

    // Round 0: L1 tool suspends with requires_host_approval_receipt == false; reject -> 0 wake.
    let (mut c0, _) = accept_http_json(&primary).map_err(|e| format!("l1-r0: {e}"))?;
    send_sse_tool_call(
        &mut c0,
        "ca-l1-reject",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": safe_sid,
            "tool_name": "gated_write_01",
            "arguments": { "id": "l1-deny" }
        }),
        260,
    )?;
    drop(c0);

    let (l1_aid, l1_entry) = wait_for_approval_entry(&mut c, &sid)?;
    assert!(
        !l1_entry.requires_host_approval_receipt,
        "L1 MCP tool in ControlledApproval should use scoped approval (no host receipt required)"
    );
    assert!(
        !marker.exists(),
        "pending L1 approval must not wake Dormant server"
    );
    reject_approval(&mut c, &sid, l1_aid)?;

    // Round 1: rejected L1 never woke server; now L2 tool suspends with requires_host_approval_receipt == true!
    let (mut c1, creq1) = accept_http_json(&primary).map_err(|e| format!("l1-r1: {e}"))?;
    assert_eq!(last_tool_result(&creq1), "User denied tool execution");
    assert!(
        !marker.exists(),
        "rejected L1 approval must leave server Dormant"
    );

    send_sse_tool_call(
        &mut c1,
        "ca-l2-approve",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": safe_sid,
            "tool_name": "gated_ext_02",
            "arguments": { "id": "l2-ok" }
        }),
        300,
    )?;
    drop(c1);

    let (l2_aid, l2_entry) = wait_for_approval_entry(&mut c, &sid)?;
    assert!(
        l2_entry.requires_host_approval_receipt,
        "L2 MCP tool in ControlledApproval MUST require host_approval_receipt"
    );
    assert!(
        !marker.exists(),
        "pending L2 approval must not wake Dormant server"
    );

    // Unattested ApprovedOnce for L2 MUST fail closed and leave server Dormant.
    let unattested = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: sid.clone(),
        approval_id: l2_aid.clone(),
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: None,
    }))?;
    assert!(
        matches!(unattested, ServerFrame::Error { .. }),
        "unattested L2 approval must be denied, got: {unattested:?}"
    );
    assert!(
        !marker.exists(),
        "failed unattested approval must not wake server"
    );

    // Attest via AttestHumanApproval (validates Ticket + mcp_min_autonomy) and approve!
    let receipt_id = attest_tool_approval(
        &mut c,
        &sid,
        &l2_aid,
        &l2_entry,
        ToolApprovalResolution::ApprovedOnce,
    )?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: sid.clone(),
        approval_id: l2_aid,
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: Some(receipt_id),
    }))?
    else {
        return Err("attested L2 ResolveToolApproval failed".into());
    };

    // Round 2: approved L2 lazily woke server and returned real stdio result; now L0 auto-allows!
    let (mut c2, creq2) = accept_http_json(&primary).map_err(|e| format!("l1-r2: {e}"))?;
    let res_l2_ok = last_tool_result(&creq2);
    assert!(
        res_l2_ok.contains("gated_ext_02") && res_l2_ok.contains("l2-ok"),
        "approved L2 MCP tool must execute, got: {res_l2_ok}"
    );
    assert!(
        marker.exists(),
        "approved L2 MCP tool must lazily wake server"
    );

    send_sse_tool_call(
        &mut c2,
        "ca-l0-auto",
        MCP_INVOKE_NAME,
        &json!({
            "server_id": safe_sid,
            "tool_name": "gated_ro_00",
            "arguments": { "id": "ro-fast" }
        }),
        350,
    )?;

    // Round 3: L0 tool executed directly without any ToolApproval prompt!
    let (mut c3, creq3) = accept_http_json(&primary).map_err(|e| format!("l1-r3: {e}"))?;
    let res_l0_ok = last_tool_result(&creq3);
    assert!(
        res_l0_ok.contains("gated_ro_00") && res_l0_ok.contains("ro-fast"),
        "L0 MCP tool must auto-allow in ControlledApproval, got: {res_l0_ok}"
    );
    send_sse_text(&mut c3, "controlled approval gating verified", 390)?;
    wait_idle(&mut c, &sid)?;

    let ServerFrame::QueryResult {
        result: R::McpServerList { servers: final_s },
        ..
    } = c.ping(query_frame(Q::ListMcpServers {
        workspace_scope_id: None,
    }))?
    else {
        return Err("ListMcpServers final failed".into());
    };
    assert_eq!(final_s[0].spawn_count, SafeU64::new(1)?);

    let rows_all = guardian_rows(&daemon.db_path, &sid)?;
    assert!(rows_all.iter().any(|r| {
        r.0 == "ca-l1-reject" && r.1 == "deterministic_rule" && r.2 == "escalate_needs_you"
    }));
    assert!(rows_all.iter().any(|r| {
        r.0 == "ca-l2-approve" && r.1 == "deterministic_rule" && r.2 == "escalate_needs_you"
    }));

    daemon.shutdown()
}
