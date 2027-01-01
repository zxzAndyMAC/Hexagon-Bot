//! D82 Final Polish Integration Regression Suite (`INV-D82-02`, `INV-D82-03`, `INV-D82-04`).
//!
//! Covers all `D82-BACKEND-CURE` invariants with positive and negative controls:
//! - P0-1 (`INV-D82-02`): `LoadSession` dynamic envelope budget, 32,768 B single-entry replay
//!   (`seq 1..17` + `seq 18` with 8 `read_chip` + 1 `approval` + reasoning fold + `seq 19..20`),
//!   12,000 B `proposed_plans` full-load forward progress with zero `InvalidFrame`, sequence gaps,
//!   and zero empty trailing spin.
//! - P0-2 (`INV-D82-03`): Structured display-name & service-name guard accepting all 11 positive
//!   product/CJK/hyphenated names while rejecting all 15 credential/high-entropy/UUID/bidi/path
//!   negatives with `ErrorCode::SecretRedactionBlocked`.
//! - P1 verifies independent HTTP failover, explicit preference and native exclusion.

use hex_daemon::{
    auth::AppKey,
    platform::Agent,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    ApprovalReceiptId, AuthState, BackendDispatchReadiness, BackendId, BackendKind,
    BackendUiPrimaryState, BotId, CandidateRejectTag, ClientFrame, CommandId, CommandRequest as C,
    CommandResponse as A, ComposeDraftKind, ComposeDraftRequest, ErrorCode, HiringId,
    ModelServiceProtocol, ProposedPlanCard, ProposedPlanId, ProposedPlanStatus, ProposedPlanStep,
    QueryRequest as Q, QueryResponse as R, ReasoningFold, SafeU64, ServerFrame, ServiceDraftInput,
    ServiceKeyState, ServiceTestMode, ServiceView, SessionId, SessionTarget, TimelineEntry,
    TimelineEntryKind, ToolExecutionStatus, ToolExecutionTier, ToolReceiptSummary, TurnId,
    WorkspaceScope,
};
use ring::digest::{SHA256, digest as ring_sha256};
use rusqlite::{Connection, params};
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [82; 32];
const MAX_FRAME: usize = 64 * 1024;
const ENTRY_LIMIT: usize = 32 * 1024;
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_millis() as u64)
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

fn sha256_json(val: &impl serde::Serialize) -> Test<[u8; 32]> {
    let raw = serde_json::to_string(val)?;
    let d = ring_sha256(&SHA256, raw.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    Ok(out)
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn temp_root(prefix: &str) -> Test<(TempDir, PathBuf)> {
    let tmp = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    for rel in [
        ".local",
        ".local/bin",
        ".codex",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        private_dir(&home, rel)?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","display_name":"GPT 5.4","visibility":"list","supported_in_api":true,"supported_reasoning_levels":[{"effort":"low","description":"low"},{"effort":"high","description":"high"}]}]}"#,
    )?;
    Ok((tmp, home))
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start(home: &Path) -> Test<Self> {
        let services = HostServices::default().with_home_dir(home.to_owned());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn stop(mut self) -> Test {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command failed ({dbg}): {frame:?}").into()),
    }
}

fn command_err(c: &mut Client, cmd: C) -> Test<(ErrorCode, String)> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::Error { error, .. } => Ok((error.code, error.message)),
        frame => Err(format!("expected Error ({dbg}), got: {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err("AttestHumanApproval failed".into());
    };
    Ok(id.to_string().into())
}

fn wait_backend_ready(c: &mut Client, agent: Agent) -> Test<hex_protocol::AgentBackendStatus> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends.into_iter().find(|b| {
            b.display_name == agent.binary()
                && b.orthogonal.auth == AuthState::Authenticated
                && b.ui_status.primary == BackendUiPrimaryState::Ready
                && b.dispatch_readiness == Some(BackendDispatchReadiness::ReadyDirect)
        }) {
            return Ok(b);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {} ReadyDirect", agent.binary()).into());
        }
        thread::sleep(Duration::from_millis(60));
    }
}

fn read_http_request(stream: &mut TcpStream) -> Test<(String, String)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut header_end = None;
    let mut content_len = 0usize;
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let hdr_str = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            content_len = hdr_str
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_len
        {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let body = String::from_utf8_lossy(&buf[end..end + content_len]).into_owned();
            return Ok((head, body));
        }
    }
    Err("incomplete HTTP request".into())
}

fn write_sse_headers(stream: &mut TcpStream) -> Test {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
    )?;
    Ok(())
}

fn write_sse_chunk(
    stream: &mut TcpStream,
    delta: serde_json::Value,
    finish_reason: Option<&str>,
) -> Test {
    let payload = serde_json::json!({
        "id": "chatcmpl-d82",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }]
    });
    stream.write_all(format!("data: {payload}\n\n").as_bytes())?;
    Ok(())
}

fn write_sse_done(stream: &mut TcpStream) -> Test {
    stream.write_all(b"data: [DONE]\n\n")?;
    Ok(())
}

fn enroll_local_service(
    c: &mut Client,
    addr: SocketAddr,
    name: &str,
) -> Test<(ServiceView, BackendId)> {
    let A::ServicePrepared { prepared } = command(
        c,
        C::PrepareService {
            draft: ServiceDraftInput {
                preset_id: None,
                name: name.into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: format!("http://{addr}/v1"),
                local_no_key: true,
                brand_key: None,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("PrepareService failed".into());
    };
    let _ = query(
        c,
        Q::FetchServiceModels {
            service_or_draft_id: prepared.draft_id.to_string(),
            cursor: None,
        },
    )?;
    let A::ServiceSaved { service } = command(
        c,
        C::CreateService {
            command_id: CommandId::new(fresh_id()),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?
    else {
        return Err("CreateService failed".into());
    };
    let R::BackendList { backends } = query(
        c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("ListBackends failed".into());
    };
    let bid = backends
        .into_iter()
        .find(|b| b.display_name == name)
        .map(|b| b.backend_id)
        .ok_or("enrolled local service backend missing")?;
    Ok((service, bid))
}

fn wait_draft_status(
    db_path: &Path,
    draft_id: &hex_protocol::DraftId,
    timeout: Duration,
) -> Test<(String, serde_json::Value)> {
    let deadline = Instant::now() + timeout;
    loop {
        let db = Connection::open(db_path)?;
        let raw: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind='Draft' AND id=?",
                [draft_id.as_str()],
                |r| r.get(0),
            )
            .ok();
        if let Some(raw) = raw {
            let v: serde_json::Value = serde_json::from_str(&raw)?;
            let status = v["status"].as_str().unwrap_or("").to_owned();
            if status == "Ready" || status == "Failed" {
                return Ok((status, v));
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for draft {}", draft_id.as_str()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn make_exact_32k_seq18(
    session_id: &SessionId,
    bot_id: &BotId,
    ts: SafeU64,
) -> Test<TimelineEntry> {
    let mut receipts = Vec::new();
    for i in 0..8 {
        receipts.push(ToolReceiptSummary {
            call_id: format!("rc-read-{i}"),
            tool_name: "read_file".into(),
            tier: ToolExecutionTier::ReadChip,
            status: ToolExecutionStatus::Committed,
            summary: format!("read src/module_{i}.rs (lines 1..80)"),
            digest: None,
            affected_target: Some(format!("src/module_{i}.rs")),
            payload: None,
        });
    }
    receipts.push(ToolReceiptSummary {
        call_id: "rc-approval-1".into(),
        tool_name: "apply_patch".into(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: ToolExecutionStatus::Committed,
        summary: "applied patch to src/app.rs".into(),
        digest: None,
        affected_target: Some("src/app.rs".into()),
        payload: None,
    });
    let mut entry = TimelineEntry {
        seq: SafeU64::new(18)?,
        session_id: session_id.clone(),
        timestamp_ms: ts,
        kind: TimelineEntryKind::AssistantMessage {
            interrupted: false,
            full_text_bytes: None,
            full_text_sha256: None,
            bot_id: bot_id.clone(),
            turn_id: TurnId::new(fresh_id()),
            attempt_epoch: SafeU64::new(1)?,
            backend_id: BackendId::new(fresh_id()),
            model_id: "deepseek-v4.1-flash".into(),
            text: "Summary of deep inspection across 8 files and 1 approved edit.".into(),
            reasoning_summary: Some(ReasoningFold {
                summary_text: String::new(),
                duration_ms: SafeU64::new(4200)?,
                tok_per_sec: Some(42.5),
            }),
            tool_receipts: receipts,
            routing_rationale: None,
        },
    };
    let base_len = serde_json::to_string(&entry)?.len();
    assert!(base_len < ENTRY_LIMIT);
    let pad = ENTRY_LIMIT - base_len;
    if let TimelineEntryKind::AssistantMessage {
        reasoning_summary: Some(fold),
        ..
    } = &mut entry.kind
    {
        fold.summary_text = "x".repeat(pad);
    }
    let final_len = serde_json::to_string(&entry)?.len();
    assert_eq!(
        final_len, ENTRY_LIMIT,
        "seq 18 entry must be exactly 32,768 bytes"
    );
    Ok(entry)
}

#[test]
fn p0_1_load_session_exact_replay_32k_entry_full_plans_and_gaps() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home) = temp_root("hx-d82-p01-")?;
    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;

    // Create a session via wire command.
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let bot_id = bots.first().ok_or("no default bot")?.bot_id.clone();
    let A::SessionCreated { session } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("FlowForge-三引擎实战群-V16".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let ts = SafeU64::new(now_ms())?;

    // Seed seq 1..17 (~30.5 KiB total), seq 18 (exact 32,768 B with 8 read_chip + 1 approval + fold),
    // seq 19 (user_message), and seq 20 (assistant_message with 1 read_chip).
    {
        let db = Connection::open(&db_path)?;
        let mut s_summary = session.clone();
        for seq in 1..=17u64 {
            let entry = TimelineEntry {
                seq: SafeU64::new(seq)?,
                session_id: sid.clone(),
                timestamp_ms: ts,
                kind: if seq % 2 == 1 {
                    TimelineEntryKind::UserMessage {
                        steered_turn_id: None,
                        text: format!("user turn #{seq}: {}", "u".repeat(1620)),
                        mentions: vec![],
                        reply_to: None,
                        attachments: vec![],
                    }
                } else {
                    TimelineEntryKind::AssistantMessage {
                        interrupted: false,
                        full_text_bytes: None,
                        full_text_sha256: None,
                        bot_id: bot_id.clone(),
                        turn_id: TurnId::new(fresh_id()),
                        attempt_epoch: SafeU64::new(1)?,
                        backend_id: BackendId::new(fresh_id()),
                        model_id: "deepseek-v4.1-flash".into(),
                        text: format!("assistant turn #{seq}: {}", "a".repeat(1500)),
                        reasoning_summary: None,
                        tool_receipts: vec![],
                        routing_rationale: None,
                    }
                },
            };
            db.execute(
                "INSERT INTO wire_timeline(session, seq, body) VALUES(?,?,?)",
                params![sid.as_str(), seq as i64, serde_json::to_string(&entry)?],
            )?;
        }
        let seq18 = make_exact_32k_seq18(&sid, &bot_id, ts)?;
        db.execute(
            "INSERT INTO wire_timeline(session, seq, body) VALUES(?,?,?)",
            params![sid.as_str(), 18i64, serde_json::to_string(&seq18)?],
        )?;
        let seq19 = TimelineEntry {
            seq: SafeU64::new(19)?,
            session_id: sid.clone(),
            timestamp_ms: ts,
            kind: TimelineEntryKind::UserMessage {
                steered_turn_id: None,
                text: "Verify Bailian follow-up after seq 18".into(),
                mentions: vec![],
                reply_to: None,
                attachments: vec![],
            },
        };
        let seq20 = TimelineEntry {
            seq: SafeU64::new(20)?,
            session_id: sid.clone(),
            timestamp_ms: ts,
            kind: TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: bot_id.clone(),
                turn_id: TurnId::new(fresh_id()),
                attempt_epoch: SafeU64::new(1)?,
                backend_id: BackendId::new(fresh_id()),
                model_id: "qwen-max".into(),
                text: "Bailian confirmed all receipts persisted.".into(),
                reasoning_summary: None,
                tool_receipts: vec![ToolReceiptSummary {
                    call_id: "rc-bailian-1".into(),
                    tool_name: "read_file".into(),
                    tier: ToolExecutionTier::ReadChip,
                    status: ToolExecutionStatus::Committed,
                    summary: "read README.md".into(),
                    digest: None,
                    affected_target: Some("README.md".into()),
                    payload: None,
                }],
                routing_rationale: None,
            },
        };
        for (seq, entry) in [(19i64, seq19), (20i64, seq20)] {
            db.execute(
                "INSERT INTO wire_timeline(session, seq, body) VALUES(?,?,?)",
                params![sid.as_str(), seq, serde_json::to_string(&entry)?],
            )?;
        }
        s_summary.last_seq = SafeU64::new(20)?;
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![serde_json::to_string(&s_summary)?, sid.as_str()],
        )?;
    }

    // Page 1: since_seq = None -> returns seq 1..17, truncated = true, frame <= 64 KiB.
    let frame1 = c.ping(query_frame(Q::LoadSession {
        session_id: sid.clone(),
        since_seq: None,
        limit: None,
    }))?;
    let frame1_len = serde_json::to_vec(&frame1)?.len();
    assert!(
        frame1_len <= MAX_FRAME,
        "page 1 exceeded MAX_FRAME: {frame1_len}"
    );
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot: p1 },
        ..
    } = frame1
    else {
        return Err(format!("page 1 unexpected frame: {frame1:?}").into());
    };
    assert_eq!(p1.head_seq.get(), 20);
    assert!(p1.truncated, "page 1 must be truncated before 32k seq 18");
    assert_eq!(p1.entries.len(), 17);
    assert_eq!(p1.entries.last().map(|e| e.seq.get()), Some(17));

    // Page 2: since_seq = Some(17) -> returns seq 18..20, truncated = false, frame <= 64 KiB.
    let frame2 = c.ping(query_frame(Q::LoadSession {
        session_id: sid.clone(),
        since_seq: Some(SafeU64::new(17)?),
        limit: None,
    }))?;
    let frame2_len = serde_json::to_vec(&frame2)?.len();
    assert!(
        frame2_len <= MAX_FRAME,
        "page 2 exceeded MAX_FRAME: {frame2_len}"
    );
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot: p2 },
        ..
    } = frame2
    else {
        return Err(format!("page 2 unexpected frame: {frame2:?}").into());
    };
    assert_eq!(p2.head_seq.get(), 20);
    assert!(!p2.truncated, "page 2 must finish cleanly");
    assert_eq!(
        p2.entries.iter().map(|e| e.seq.get()).collect::<Vec<_>>(),
        vec![18, 19, 20]
    );
    if let TimelineEntryKind::AssistantMessage {
        tool_receipts,
        reasoning_summary,
        ..
    } = &p2.entries[0].kind
    {
        assert_eq!(tool_receipts.len(), 9);
        assert!(reasoning_summary.is_some());
    } else {
        return Err("seq 18 must be AssistantMessage".into());
    }

    // Now pack ~12,000 B of `proposed_plans` into w3_plans -> STILL zero InvalidFrame and
    // forward progress guaranteed across all pages!
    {
        let db = Connection::open(&db_path)?;
        for idx in 0..3 {
            let tid = TurnId::new(fresh_id());
            let plan = ProposedPlanCard {
                plan_id: ProposedPlanId::new(format!("plan-d82-{idx}")),
                session_id: sid.clone(),
                turn_id: Some(tid.clone()),
                title: format!("Full plan #{idx}"),
                steps: vec![ProposedPlanStep {
                    step_id: format!("step-{idx}"),
                    summary: "p".repeat(3_500),
                    completed: false,
                    evidence_summary: None,
                }],
                status: ProposedPlanStatus::Pending,
                revision_note: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                workspace_scope_id: None,
            };
            let body = serde_json::to_string(&plan)?;
            db.execute(
                "INSERT INTO w3_plans(plan, session, turn, epoch, generation, body)
                 VALUES(?,?,?,?,NULL,?)",
                params![
                    plan.plan_id.as_str(),
                    sid.as_str(),
                    tid.as_str(),
                    1i64,
                    body
                ],
            )?;
        }
    }
    let mut cursor = None;
    let mut collected = Vec::new();
    for step in 0..8 {
        let frame = c.ping(query_frame(Q::LoadSession {
            session_id: sid.clone(),
            since_seq: cursor,
            limit: None,
        }))?;
        let raw_len = serde_json::to_vec(&frame)?.len();
        assert!(
            raw_len <= MAX_FRAME,
            "full-plans page {step} exceeded MAX_FRAME: {raw_len}"
        );
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = frame
        else {
            return Err(format!("full-plans page {step} failed: {frame:?}").into());
        };
        assert!(
            !snapshot.entries.is_empty(),
            "page {step} must make forward progress"
        );
        if step == 0 {
            assert!(
                !snapshot.proposed_plans.is_empty(),
                "page 0 must preserve proposed_plans"
            );
        }
        let last = snapshot.entries.last().map(|e| e.seq).ok_or("empty")?;
        collected.extend(snapshot.entries.into_iter().map(|e| e.seq.get()));
        if !snapshot.truncated {
            break;
        }
        cursor = Some(last);
    }
    assert_eq!(collected, (1..=20).collect::<Vec<_>>());

    // Sequence gap safety + trailing missing rows zero-spin check.
    let A::SessionCreated {
        session: gap_session,
    } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("Gap Test".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession gap failed".into());
    };
    {
        let db = Connection::open(&db_path)?;
        for seq in [1u64, 2, 5] {
            let entry = TimelineEntry {
                seq: SafeU64::new(seq)?,
                session_id: gap_session.session_id.clone(),
                timestamp_ms: ts,
                kind: TimelineEntryKind::UserMessage {
                    steered_turn_id: None,
                    text: format!("gap msg {seq}"),
                    mentions: vec![],
                    reply_to: None,
                    attachments: vec![],
                },
            };
            db.execute(
                "INSERT INTO wire_timeline(session, seq, body) VALUES(?,?,?)",
                params![
                    gap_session.session_id.as_str(),
                    seq as i64,
                    serde_json::to_string(&entry)?
                ],
            )?;
        }
        let mut s_gap = gap_session.clone();
        s_gap.last_seq = SafeU64::new(5)?;
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![
                serde_json::to_string(&s_gap)?,
                gap_session.session_id.as_str()
            ],
        )?;
    }
    let R::SessionLoaded { snapshot: gap_snap } = query(
        &mut c,
        Q::LoadSession {
            session_id: gap_session.session_id.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession gap failed".into());
    };
    assert_eq!(
        gap_snap
            .entries
            .iter()
            .map(|e| e.seq.get())
            .collect::<Vec<_>>(),
        vec![1, 2, 5]
    );
    assert!(
        !gap_snap.truncated,
        "sequence gap ending at head_seq must NOT report truncated=true"
    );

    // Trailing missing rows: head_seq = 9 but storage ends at seq 5 -> must NOT spin with truncated=true.
    {
        let db = Connection::open(&db_path)?;
        let mut s_gap = gap_session.clone();
        s_gap.last_seq = SafeU64::new(9)?;
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![
                serde_json::to_string(&s_gap)?,
                gap_session.session_id.as_str()
            ],
        )?;
    }
    let R::SessionLoaded {
        snapshot: tail_snap,
    } = query(
        &mut c,
        Q::LoadSession {
            session_id: gap_session.session_id,
            since_seq: Some(SafeU64::new(5)?),
            limit: None,
        },
    )?
    else {
        return Err("LoadSession trailing failed".into());
    };
    assert!(tail_snap.entries.is_empty());
    assert!(
        !tail_snap.truncated,
        "exhausted storage after from_seq must NOT report truncated=true"
    );

    daemon.stop()
}

#[test]
fn p0_2_display_name_structured_guard_positive_and_negative_matrix() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home) = temp_root("hx-d82-p02-")?;
    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;

    // Positive matrix for PrepareService (10 service display names).
    let service_positives = [
        "Bailian Token Plan",
        "OpenAI Token Proxy",
        "API Key Manager",
        "OAuth Gateway",
        "OpenAI-Compatible-V2",
        "Bailian-Token-Plan-2026",
        "DeepSeek-V4.1-Flash",
        "阿里云百炼大模型服务平台",
        "阿里云百炼 Token 套餐",
        "Auth Token Reviewer",
    ];
    for name in service_positives {
        let A::ServicePrepared { prepared } = command(
            &mut c,
            C::PrepareService {
                draft: ServiceDraftInput {
                    preset_id: None,
                    brand_key: None,
                    name: name.into(),
                    protocol: ModelServiceProtocol::OpenAiChat,
                    base_url: "https://token-plan.example.invalid/compatible-mode/v1".into(),
                    local_no_key: false,
                },
                expected_rev: None,
                target_service_id: None,
            },
        )?
        else {
            return Err(format!("PrepareService must accept {name:?}").into());
        };
        assert!(!prepared.draft_id.as_str().is_empty());
    }

    // Positive matrix for display labels via UpdateSessionMeta (all 11 including CJK-hyphen).
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let bot_id = bots.first().ok_or("no default bot")?.bot_id.clone();
    let A::SessionCreated { session } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: WorkspaceScope::Unbound,
            title: Some("Initial".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    for title in service_positives
        .into_iter()
        .chain(["FlowForge-三引擎实战群-V16"])
    {
        let A::SessionMetaUpdated { summary } = command(
            &mut c,
            C::UpdateSessionMeta {
                session_id: session.session_id.clone(),
                title: Some(title.into()),
                pinned: None,
                archived: None,
            },
        )?
        else {
            return Err(format!("UpdateSessionMeta must accept {title:?}").into());
        };
        assert_eq!(summary.title, title);
    }

    // Negative matrix: all 15 forbidden patterns must fail with SecretRedactionBlocked.
    let shared_negatives = [
        "sk-proj-0123456789abcdef",
        "ghp_0123456789abcdef0123",
        "AKIAIOSFODNN7EXAMPLE",
        "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcd",
        "token=mysecretvalue123",
        "token: supersecret99",
        "api_key=abc12345",
        "password=hunter2",
        "-----BEGIN PRIVATE KEY-----",
        "A9k7g2Zt5Q1hM3xP",
        "deadbeefcafebabe1234",
        "aB9k-7G2z-T5q1-H8mN",
        "550e8400-e29b-41d4-a716-446655440000",
        "bad\u{202e}name",
    ];
    for bad in shared_negatives {
        let (code, _) = command_err(
            &mut c,
            C::PrepareService {
                draft: ServiceDraftInput {
                    preset_id: None,
                    brand_key: None,
                    name: bad.into(),
                    protocol: ModelServiceProtocol::OpenAiChat,
                    base_url: "https://example.invalid/v1".into(),
                    local_no_key: false,
                },
                expected_rev: None,
                target_service_id: None,
            },
        )?;
        assert_eq!(
            code,
            ErrorCode::SecretRedactionBlocked,
            "PrepareService must block {bad:?} with SecretRedactionBlocked"
        );
        let (title_code, _) = command_err(
            &mut c,
            C::UpdateSessionMeta {
                session_id: session.session_id.clone(),
                title: Some(bad.into()),
                pinned: None,
                archived: None,
            },
        )?;
        assert_eq!(
            title_code,
            ErrorCode::SecretRedactionBlocked,
            "UpdateSessionMeta must block {bad:?} with SecretRedactionBlocked"
        );
    }
    let (slash_code, _) = command_err(
        &mut c,
        C::PrepareService {
            draft: ServiceDraftInput {
                preset_id: None,
                brand_key: None,
                name: "foo/bar".into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: "https://example.invalid/v1".into(),
                local_no_key: false,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?;
    assert_eq!(
        slash_code,
        ErrorCode::SecretRedactionBlocked,
        "PrepareService must block slash path segment"
    );

    daemon.stop()
}

fn install_probe_only(home: &Path, name: &str) -> Test {
    let file = home.join(".local/bin").join(name);
    let script = r#"#!/bin/sh
case "$1" in
--version) echo "@VERSION@"; exit 0;;
--help) echo "app-server"; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
models) printf 'neon\tNeon\n'; exit 0;;
esac
echo hit >> "$HOME/@NAME@.hits"
exit 1
"#
    .replace(
        "@VERSION@",
        if name == "agy" {
            "agy 1.4.2"
        } else {
            "codex-cli 0.177.4"
        },
    )
    .replace("@NAME@", name);
    write_exec(&file, &script)?;
    let out = std::process::Command::new(&file)
        .env_clear()
        .env("HOME", home)
        .arg("--version")
        .output()?;
    assert!(out.status.success());
    Ok(())
}

fn count_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

fn wait_hiring_interview_turns(c: &mut Client, min_turns: usize) -> Test {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let R::ActiveHiringSession { session } = query(c, Q::GetActiveHiringSession)? else {
            return Err("GetActiveHiringSession failed".into());
        };
        if let Some(sess) = session
            && sess.interview_turns.len() >= min_turns
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {min_turns} interview turns").into());
        }
        thread::sleep(Duration::from_millis(80));
    }
}

fn wait_hiring_peer_reviews(c: &mut Client, min_reviews: usize) -> Test {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let R::ActiveHiringSession { session } = query(c, Q::GetActiveHiringSession)? else {
            return Err("GetActiveHiringSession failed".into());
        };
        if let Some(sess) = session
            && sess.peer_reviews.len() >= min_reviews
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {min_reviews} peer reviews").into());
        }
        thread::sleep(Duration::from_millis(80));
    }
}

#[test]
fn p1_compose_and_hiring_http_failover_and_strict_preferred() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home) = temp_root("hx-d82-p1-")?;
    let codex_hits = home.join("codex.hits");
    let agy_hits = home.join("agy.hits");
    install_probe_only(&home, "codex")?;
    install_probe_only(&home, "agy")?;

    // Also run a Verified NON-composer HTTP service (`is_background_utility == false`) to verify
    // `INV-D81-02`: Compose MUST NOT pick it when `background_utility` is unset.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let http_non_test_hits = Arc::new(AtomicUsize::new(0));
    let http_non_test_hits_c = Arc::clone(&http_non_test_hits);
    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_c.load(Ordering::Acquire) {
            let Ok((mut io, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let Ok((head, body)) = read_http_request(&mut io) else {
                continue;
            };
            if head.starts_with("GET /v1/models") {
                let payload = r#"{"data":[{"id":"non-composer-model"}]}"#;
                let _ = io.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                    .as_bytes(),
                );
            } else if body.contains("Say A") {
                let _ = write_sse_headers(&mut io);
                let _ = write_sse_chunk(&mut io, serde_json::json!({"content": "A"}), Some("stop"));
                let _ = write_sse_done(&mut io);
            } else {
                http_non_test_hits_c.fetch_add(1, Ordering::AcqRel);
                let _ = io.write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });

    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;
    let codex_b = wait_backend_ready(&mut c, Agent::Codex)?;
    let agy_b = wait_backend_ready(&mut c, Agent::Agy)?;
    let (svc, _http_bid) = enroll_local_service(&mut c, addr, "DeepSeek NonComposer")?;
    let kind = "TestServiceMinimalGeneration";
    let _ = attest(
        &mut c,
        kind,
        svc.id.as_str(),
        svc.rev.get().to_string(),
        sha256_json(&(
            svc.id.as_str(),
            svc.rev,
            &svc.endpoint_display,
            ModelServiceProtocol::OpenAiChat,
            ServiceKeyState::LocalNoKey,
        ))?,
        sha256_json(&(kind, svc.id.as_str(), "non-composer-model"))?,
    )?;
    let _ = command(
        &mut c,
        C::TestService {
            service_or_draft_id: svc.id.to_string(),
            mode: ServiceTestMode::MinimalGeneration,
            model_id: Some("non-composer-model".into()),
        },
    )?;

    let db_path = home.join(".hexagon/v2/db/main.sqlite");

    // A verified but unselected service cannot compose, even with ready CLIs.
    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Native exclusion".into(),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("draft".into());
    };
    let (status, _) = wait_draft_status(&db_path, &draft_id, Duration::from_secs(15))?;
    assert_eq!(status, "Ready");
    assert_eq!(http_non_test_hits.load(Ordering::Acquire), 0);
    for native in [codex_b, agy_b] {
        assert_eq!(
            command_err(
                &mut c,
                C::StartHiringSession {
                    role_intent: "Native exclusion".into(),
                    workspace_scope_id: None,
                    target_group_id: None,
                    preferred_backend_id: Some(native.backend_id),
                }
            )?
            .0,
            ErrorCode::BackendUnavailable
        );
    }
    assert_eq!((count_lines(&codex_hits), count_lines(&agy_hits)), (0, 0));
    stop.store(true, Ordering::Release);
    srv.join().map_err(|_| "http fixture")?;
    daemon.stop()?;

    // The catalog has one background selection. The synthetic host can supply two.
    let (_http_tmp, home) = temp_root("hx-d82-http-")?;
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let run = home.join(".hexagon/v2/run");
    let listeners = [
        TcpListener::bind("127.0.0.1:0")?,
        TcpListener::bind("127.0.0.1:0")?,
    ];
    let ids = [BackendId::new(fresh_id()), BackendId::new(fresh_id())];
    let routes = serde_json::to_vec(&[0, 1].map(|i| {
        serde_json::json!({
            "id":ids[i], "model":"chat-test","api":"chat","address":listeners[i].local_addr().ok(),
            "composer":true,"output_micro_usd_per_1m":1
        })
    }))?;
    let hits = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let counts = hits.clone();
    let (end, done) = std::sync::mpsc::channel::<()>();
    for l in &listeners {
        l.set_nonblocking(true)?;
    }
    let srv = thread::spawn(move || -> Result<(), String> {
        while matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            for (i, l) in listeners.iter().enumerate() {
                let Ok((mut io, _)) = l.accept() else {
                    continue;
                };
                let (_, body) = read_http_request(&mut io).map_err(|e| e.to_string())?;
                counts[i].fetch_add(1, Ordering::AcqRel);
                if i == 0 {
                    io.write_all(b"HTTP/1.1 503 Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").map_err(|e|e.to_string())?;
                    continue;
                }
                let text = if body.contains("Design ONE virtual employee candidate") {
                    r##"{"display_name":"HTTP Specialist","work_soul_summary":"Reliable failover hire","work_soul_markdown":"# Mission\nDeliver verified solutions.","persona_style_markdown":"Concise and structured.","recommended_skills":[],"recommended_mcp_servers":[]}"##
                } else if body.contains("Evaluate this candidate strictly") {
                    r#"{"verdict":"recommend_hire","summary":"Strong technical depth.","risk_points":[],"follow_up_questions":[]}"#
                } else if body.contains("Interviewer Question") {
                    "Deterministic failover works."
                } else {
                    r#"{"rationale":"Drafted after service failure","members":[{"name":"HTTP bot","soul":"Built reliably"}]}"#
                };
                write_sse_headers(&mut io)
                    .and_then(|_| {
                        write_sse_chunk(&mut io, serde_json::json!({"content":text}), None)
                    })
                    .and_then(|_| write_sse_chunk(&mut io, serde_json::json!({}), Some("stop")))
                    .and_then(|_| write_sse_done(&mut io))
                    .map_err(|e| e.to_string())?;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    });
    let daemon = Daemon {
        sock: run.join("daemon.sock"),
        handle: Some(thread::spawn(move || {
            hex_daemon::transport::serve_live(&run, KEY, Some(&routes))
        })),
    };
    let mut c = daemon.client()?;
    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Design a failover-resilient bot".into(),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("ComposeDraftStarted expected".into());
    };
    let (status, draft_row) = wait_draft_status(&db_path, &draft_id, Duration::from_secs(15))?;
    let phases: String = Connection::open(&db_path)?.query_row(
        "SELECT COALESCE(group_concat(phase || '-' || (turn=attempt)),'none') FROM live_grants",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        status, "Ready",
        "{draft_row} HTTP requests {hits:?} phases {phases}"
    );
    assert_eq!(
        draft_row["origin"]["Fixture"]["backend_id"].as_str(),
        Some(ids[1].as_str())
    );
    let final_event: serde_json::Value = {
        let db = Connection::open(&db_path)?;
        let raw: String = db.query_row(
            "SELECT body FROM wire_log WHERE topic LIKE ? ORDER BY seq DESC LIMIT 1",
            [format!("%{}%", draft_id.as_str())],
            |r| r.get(0),
        )?;
        serde_json::from_str(&raw)?
    };
    let rec_slot =
        final_event["event"]["draft"]["bots"][0]["recommended_slots"][0]["backend_id"].as_str();
    assert_eq!(
        rec_slot,
        Some(ids[1].as_str()),
        "BotDraft.recommended_slots must record winning secondary HTTP route: {final_event}"
    );
    let grants: (i64, i64) = Connection::open(&db_path)?.query_row(
        "SELECT SUM(phase='fenced' AND turn=attempt), SUM(phase='completed' AND turn=?1)
        FROM live_grants WHERE draft=1 AND json_extract(origin,'$.session')=?1",
        [draft_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(grants, (1, 1));
    assert_eq!(hits[0].load(Ordering::Acquire), 1);
    assert_eq!(hits[1].load(Ordering::Acquire), 1);
    let A::ComposeDraftStarted {
        draft_id: pinned_draft,
    } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Explicitly pinned to failing primary HTTP".into(),
                preferred_backend_id: Some(ids[0].clone()),
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("ComposeDraftStarted pinned expected".into());
    };
    let (pinned_status, _) = wait_draft_status(&db_path, &pinned_draft, Duration::from_secs(15))?;
    assert_eq!(
        pinned_status, "Failed",
        "explicit preferred_backend_id must NOT silently switch to secondary HTTP"
    );
    assert_eq!(hits[1].load(Ordering::Acquire), 1);
    let (hire_pin_code, _) = command_err(
        &mut c,
        C::StartHiringSession {
            role_intent: "Pinned engine test".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: Some(ids[0].clone()),
        },
    )?;
    assert_eq!(hire_pin_code, ErrorCode::BackendUnavailable);
    assert_eq!(hits[1].load(Ordering::Acquire), 1);
    let before_hire = hits[0].load(Ordering::Acquire);
    let A::HiringSessionUpdated { session: h_sess } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "Rust reliability architect".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?
    else {
        return Err("StartHiringSession failover expected".into());
    };
    let hid: HiringId = h_sess.hiring_id.clone();
    let cand1 = h_sess
        .current_candidate
        .as_ref()
        .ok_or("candidate 1 missing")?;
    assert_eq!(
        cand1.recommended_backend_id.as_ref(),
        Some(&ids[1]),
        "StartHiringSession must record winning secondary HTTP route"
    );

    // 5. SendInterviewTurn: succeeds via secondary HTTP (preferred winning route).
    let _ = command(
        &mut c,
        C::SendInterviewTurn {
            hiring_id: hid.clone(),
            text: "How do you handle engine failover?".into(),
            voice_audio_token: None,
            speak_reply: false,
        },
    )?;
    wait_hiring_interview_turns(&mut c, 2)?;

    let A::HiringSessionUpdated { session: swapped } = command(
        &mut c,
        C::SwapHiringCandidate {
            hiring_id: hid.clone(),
            negative_tags: vec![CandidateRejectTag::TooVerbose],
            note: Some("Prefer sharper engineering focus".into()),
        },
    )?
    else {
        return Err("SwapHiringCandidate failover expected".into());
    };
    assert_eq!(
        swapped
            .current_candidate
            .as_ref()
            .and_then(|x| x.recommended_backend_id.as_ref()),
        Some(&ids[1]),
        "SwapHiringCandidate must record winning secondary HTTP route"
    );

    // 7. RequestHiringPeerReview: incumbent bot reviews candidate -> fails over to secondary HTTP!
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let reviewer_id = bots.first().ok_or("no incumbent bot")?.bot_id.clone();
    let A::HiringPeerReviewStarted { reviewer_count, .. } = command(
        &mut c,
        C::RequestHiringPeerReview {
            hiring_id: hid.clone(),
            reviewer_bot_ids: vec![reviewer_id],
            focus_question: Some("Assess failover design".into()),
        },
    )?
    else {
        return Err("HiringPeerReviewStarted expected".into());
    };
    assert_eq!(reviewer_count, 1);
    wait_hiring_peer_reviews(&mut c, 1)?;

    let A::HiringOfferAccepted { bot: hired_bot, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: fresh_id().into(),
            hiring_id: hid,
            display_name: None,
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: false,
        },
    )?
    else {
        return Err("ExtendHiringOffer failed".into());
    };
    let R::FallbackChainList { chains } = query(&mut c, Q::ListFallbackChains)? else {
        return Err("ListFallbackChains failed".into());
    };
    let hired_chain = chains
        .iter()
        .find(|ch| ch.chain_id == hired_bot.fallback_chain_id)
        .ok_or("hired chain not found")?;
    assert_eq!(hired_chain.slots[0].backend_id, ids[1]);
    assert_eq!(hired_chain.slots[0].model_id, "chat-test");

    assert!(hits[0].load(Ordering::Acquire) > before_hire);
    assert!(hits[1].load(Ordering::Acquire) >= 5);
    drop(end);
    srv.join().map_err(|_| "http fixture")??;
    daemon.stop()
}
