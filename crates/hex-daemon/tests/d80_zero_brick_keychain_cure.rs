//! D80 Zero-Brick & Keychain Convergence Integration Regression Suite (`INV-D80-01..08`).
//!
//! Covers all 5 Package 1 (`D80-BACKEND-CURE`) integration contracts:
//! 1. Exact QA-style multiline + `requestAnimationFrame` / `` `window.requestAnimationFrame` ``
//!    interview `MemoryEntry` passes `Q::QueryMemories`, `Q::LoadSession`, and `ExtendHiringOffer`
//!    interview summary import cleanly.
//! 2. Poisoned real-secret `MemoryEntry` (`sk-live-...` / `Bearer ...`) injected into SQLite
//!    `wire_records(kind='MemoryEntry')`: `Q::QueryMemories` and `Q::LoadSession` (exercising
//!    `turns/handoff` & `context/cache`) do NOT brick, return sibling clean memories, and leak
//!    zero bytes of the poisoned entry; `ExtendHiringOffer` with a secret-tainted interview
//!    transcript succeeds while skipping saving the poisoned `MemoryEntry`.
//! 3. `Error::KeychainUnavailable` in wire commands (including `SaveSpeechConfig` when
//!    `vault.read_at` returns `KeychainUnavailable`) returns `ErrorCode::BackendUnavailable`
//!    with `"Keychain storage unavailable"` (never `Internal` or `Unauthorized`) and retires
//!    the deposited key.
//! 4. Hiring with a Tier 2 route whose `r.model == "default"` resolves to the backend's real
//!    first non-demo model in both `StartHiringSession` (`recommended_model_id`) and
//!    `ExtendHiringOffer` (created fallback chain slot `model_id`).
//! 5. `resolve_live` (both `ConfirmResume` and `Abandon`) appends the human-review
//!    `SystemNotice` with `code == None` (`NoticeSeverity::Info` for confirm,
//!    `NoticeSeverity::Warning` for cancel).

use hex_daemon::{
    Error,
    auth::AppKey,
    platform::{Agent, SecretStore},
    transport::{Client, HostServices, Reply, Request, serve_host, serve_with_store},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, AttachmentToken, AutonomyTier,
    BackendDispatchReadiness, BackendId, BackendKind, BackendUiPrimaryState, ClientFrame,
    CommandId, CommandRequest as C, CommandResponse as A, ErrorCode, FallbackChain, FallbackSlot,
    FallbackSlotHealth, MemoryEntry, MemoryId, MemoryKind, MemoryScope, MemorySource,
    ModelServiceProtocol, NeedsYouDecision, NeedsYouDetail, NeedsYouEntry, NoticeSeverity,
    QueryRequest as Q, QueryResponse as R, RecoveryHumanDecision, SafeU64, ServerFrame,
    ServiceDraftInput, ServiceKeyState, ServiceTestMode, ServiceView, SessionId,
    SessionPermissionMode, SessionTarget, SpeechConfigPatch, SpeechCredentialProvider,
    TimelineEntryKind, ToolApprovalId, ToolApprovalResolution, ToolPermissionProfile, TurnId,
    TurnState, WorkspaceScope,
};
use ring::{
    aead,
    digest::{SHA256, digest as ring_sha256},
    hkdf,
};
use rusqlite::{Connection, params};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [80; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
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

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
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

fn temp_root(prefix: &str, models_cache: &str) -> Test<(TempDir, PathBuf, PathBuf)> {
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
    fs::write(home.join(".codex/models_cache.json"), models_cache)?;
    let repo = private_dir(&home, "repo-d80")?;
    fs::write(repo.join("README.md"), "hello-d80\n")?;
    Ok((tmp, home, repo))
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

    fn start_with_store(
        home: &Path,
        store: impl SecretStore + Send + Sync + 'static,
    ) -> Test<Self> {
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_with_store(&run, KEY, None, store));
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
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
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

fn wait_backend(c: &mut Client, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends
            .into_iter()
            .find(|b| b.display_name == agent.binary())
        {
            let auth_ok = b.orthogonal.auth == protocol::AuthState::Authenticated;
            let ready_ok = b.ui_status.primary == BackendUiPrimaryState::Ready
                && b.dispatch_readiness == Some(BackendDispatchReadiness::ReadyDirect);
            let present_ok = !matches!(
                b.orthogonal.installation,
                protocol::InstallationState::Missing
            );
            if auth_ok && ready_ok && present_ok {
                return Ok(b);
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for backend {}", agent.binary()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn bind_workspace(c: &mut Client, repo: &Path) -> Test<WorkspaceScope> {
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: repo.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok(scope)
}

fn create_bot(
    c: &mut Client,
    name: &str,
    backend_id: BackendId,
    model_id: &str,
    perms: ToolPermissionProfile,
) -> Test<protocol::Bot> {
    let A::FallbackChainSaved { chain } = command(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: format!("{name}-chain"),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: model_id.into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = command(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            soul_markdown: format!("Role for {name}"),
            fallback_chain_id: chain.chain_id,
            tool_permissions: perms,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot)
}

fn create_session(c: &mut Client, target: SessionTarget, ws: WorkspaceScope) -> Test<SessionId> {
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target,
            workspace: ws,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    Ok(session.session_id)
}

fn set_l1(c: &mut Client, sid: &SessionId) -> Test {
    command(
        c,
        C::UpdateAppSettings {
            patch: AppSettingsPatch {
                default_autonomy_tier: Some(AutonomyTier::L1),
                ..Default::default()
            },
            host_approval_receipt_id: None,
        },
    )?;
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ControlledApproval,
            host_approval_receipt_id: None,
        },
    )?;
    Ok(())
}

fn send_msg(
    c: &mut Client,
    sid: &SessionId,
    text: &str,
    tokens: Vec<AttachmentToken>,
) -> Test<Vec<TurnId>> {
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = command(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: text.into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: tokens,
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("SendMessage failed".into());
    };
    Ok(dispatched_turn_ids)
}

fn wait_snapshot_settled(
    c: &mut Client,
    sid: &SessionId,
) -> Test<protocol::CanonicalSessionSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        let all_paused_or_empty = snapshot
            .active_turns
            .iter()
            .all(|t| t.state == TurnState::PausedUnknownSideEffect);
        if all_paused_or_empty && !snapshot.summary.is_running {
            return Ok(*snapshot);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for session settle: {:?}",
                snapshot.active_turns
            )
            .into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn wait_approval(
    c: &mut Client,
    sid: &SessionId,
    seen: &[ToolApprovalId],
) -> Test<(ToolApprovalId, NeedsYouEntry, String)> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::NeedsYouList { entries } = query(
            c,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        )?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id,
                approval_id,
                tool_name,
                ..
            } = &item.detail
                && session_id == sid
                && !seen.contains(approval_id)
            {
                return Ok((approval_id.clone(), item.clone(), tool_name.clone()));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval".into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn resolve_approval(
    c: &mut Client,
    sid: &SessionId,
    aid: &ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test {
    let kind = "ResolveToolApproval";
    let receipt = attest(
        c,
        kind,
        aid.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(kind, sid, aid, resolution, None::<&String>))?,
    )?;
    command(
        c,
        C::ResolveToolApproval {
            session_id: sid.clone(),
            approval_id: aid.clone(),
            resolution,
            note: None,
            host_approval_receipt_id: Some(receipt),
        },
    )?;
    Ok(())
}

fn resolve_recovery(
    c: &mut Client,
    entry: &NeedsYouEntry,
    decision_kind: RecoveryHumanDecision,
) -> Test {
    let decision = NeedsYouDecision::ConfirmRecovery {
        decision: decision_kind,
        new_command_id: None,
    };
    let receipt = attest(
        c,
        "NeedsYouRecoveryConfirm",
        entry.item_id.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(decision.clone(), None::<String>))?,
    )?;
    command(
        c,
        C::ResolveNeedsYou {
            item_id: entry.item_id.clone(),
            decision,
            note: None,
            host_approval_receipt_id: Some(receipt),
        },
    )?;
    Ok(())
}

fn seal_deposit(
    key: &[u8; 32],
    epoch: u64,
    receipt_id: &str,
    binding_digest: [u8; 32],
    secret: &[u8],
) -> Test<Vec<u8>> {
    let receipt = Uuid::parse_str(receipt_id)?;
    let epoch_be = epoch.to_be_bytes();
    let info: &[&[u8]] = &[b"key", &epoch_be, receipt.as_bytes(), &binding_digest];
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(key);
    let okm = prk
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| "hkdf expand")?;
    let aead_key = aead::LessSafeKey::new(aead::UnboundKey::from(okm));
    let aad = [
        b"hex-deposit-v1".as_slice(),
        &epoch_be,
        receipt.as_bytes(),
        &binding_digest,
    ]
    .concat();
    let nonce = [9u8; 12];
    let mut ct = secret.to_vec();
    let tag = aead_key
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            &mut ct,
        )
        .map_err(|_| "seal")?;
    let mut payload = Vec::with_capacity(12 + ct.len() + 16);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&ct);
    payload.extend_from_slice(tag.as_ref());
    Ok(payload)
}

fn raw_deposit(
    sock_path: &Path,
    key: &[u8; 32],
    receipt_id: Uuid,
    binding_digest: [u8; 32],
    sealed: &[u8],
) -> Test<(String, Reply)> {
    let mut stream = UnixStream::connect(sock_path)?;
    let app_key = AppKey::new(*key);
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client_nonce = [0x42u8; 32];
    stream.write_all(&[app_key.prove(&nonce), client_nonce].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;

    let write_frame = |io: &mut UnixStream, bytes: &[u8]| -> Test {
        io.write_all(&(bytes.len() as u32).to_be_bytes())?;
        io.write_all(bytes)?;
        Ok(())
    };
    let req = serde_json::to_vec(&Request::DepositCredential {
        receipt_id,
        binding_digest,
    })?;
    write_frame(&mut stream, &req)?;
    write_frame(&mut stream, sealed)?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    let mut resp = vec![0u8; len];
    stream.read_exact(&mut resp)?;
    let raw_json = String::from_utf8(resp.clone())?;
    let reply: Reply = serde_json::from_slice(&resp)?;
    Ok((raw_json, reply))
}

fn inject_memory_record(db_path: &Path, entry: &MemoryEntry) -> Test {
    let conn = Connection::open(db_path)?;
    conn.execute(
        "INSERT INTO wire_records(kind, id, body) VALUES('MemoryEntry', ?1, ?2)",
        params![entry.memory_id.as_str(), serde_json::to_string(entry)?],
    )?;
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

struct HiringHttp {
    addr: SocketAddr,
    worker: Option<JoinHandle<()>>,
}
impl Drop for HiringHttp {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = TcpStream::connect(self.addr);
            let _ = worker.join();
        }
    }
}

fn hiring_fixture(home: &Path, reply: &'static str) -> Test<HiringHttp> {
    write_exec(
        &home.join(".local/bin/codex"),
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
exit 91
"#,
    )?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let worker = thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let Ok((head, body)) = read_http_request(&mut stream) else {
                break;
            };
            if head.starts_with("GET /v1/models") {
                let data = r#"{"data":[{"id":"gpt-5.4"}]}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                );
                continue;
            }
            let content = if body.contains("Say A") {
                "A"
            } else if body.contains("Design ONE virtual employee") {
                r##"{"display_name":"Frame Specialist","work_soul_summary":"Render loop engineer","work_soul_markdown":"# Mission\nBuild smooth UI loops","persona_style_markdown":"Direct and clear","recommended_skills":[],"recommended_mcp_servers":[]}"##
            } else {
                reply
            };
            let payload = serde_json::json!({"model":"gpt-5.4","choices":[{"index":0,"delta":{"content":content},"finish_reason":"stop"}]});
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {payload}\n\ndata: [DONE]\n\n"
            );
        }
    });
    Ok(HiringHttp {
        addr,
        worker: Some(worker),
    })
}

fn hiring_route(
    c: &mut Client,
    server: &HiringHttp,
    native: &BackendId,
    role: &str,
) -> Test<BackendId> {
    let refused = c.ping(cmd_frame(C::StartHiringSession {
        role_intent: role.into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: Some(native.clone()),
    }))?;
    assert!(
        matches!(refused, ServerFrame::Error{error,..} if error.code==ErrorCode::BackendUnavailable)
    );
    let (svc, bid) = enroll_local_service(c, server.addr, "Hiring HTTP")?;
    let kind = "TestServiceMinimalGeneration";
    let _ = attest(
        c,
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
        sha256_json(&(kind, svc.id.as_str(), "gpt-5.4"))?,
    )?;
    let _ = command(
        c,
        C::TestService {
            service_or_draft_id: svc.id.to_string(),
            mode: ServiceTestMode::MinimalGeneration,
            model_id: Some("gpt-5.4".into()),
        },
    )?;
    Ok(bid)
}

fn wait_interview_turns(c: &mut Client, expected_turns: usize) -> Test {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::ActiveHiringSession { session } = query(c, Q::GetActiveHiringSession)? else {
            return Err("GetActiveHiringSession failed".into());
        };
        if let Some(sess) = session
            && sess.interview_turns.len() >= expected_turns
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for interview turns".into());
        }
        thread::sleep(Duration::from_millis(40));
    }
}

/// 1. Exact QA-style multiline + `requestAnimationFrame` / `` `window.requestAnimationFrame` ``
///    interview `MemoryEntry` passes `Q::QueryMemories`, `Q::LoadSession`, and `ExtendHiringOffer`
///    interview summary import cleanly.
#[test]
fn d80_1_multiline_and_code_identifier_memory_passes_query_load_and_hiring_import() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let models_json = r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    let (_tmp, home, _repo) = temp_root("hx-d80-m1-", models_json)?;
    let http = hiring_fixture(
        &home,
        r#"Use `requestAnimationFrame()` and `window.requestAnimationFrame` with max_recovery_attempts."#,
    )?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex)?;
    let http_id = hiring_route(
        &mut c,
        &http,
        &codex_b.backend_id,
        "Frontend animation specialist",
    )?;

    // Inject an exact QA-style multiline + requestAnimationFrame MemoryEntry directly in SQLite.
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let ts = SafeU64::from_u32(1_700_000_000);
    let qa_mem_id = MemoryId::new("01a2a6b0-c808-71d8-ab8d-0011e520df9e".to_owned());
    let qa_content = "user: How do you throttle canvas animations?\nassistant: Prefer `requestAnimationFrame()` and `window.requestAnimationFrame` over timers.\n\tKeep max_recovery_attempts bounded and preserve Last-Event-ID.";
    inject_memory_record(
        &db_path,
        &MemoryEntry {
            memory_id: qa_mem_id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Convention,
            source: MemorySource::AutoDistilled,
            content: qa_content.to_owned(),
            provenance: Some("hiring:qa-repro".into()),
            confidence: 0.85,
            pinned: false,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            source_turn_id: None,
        },
    )?;

    // Q::QueryMemories MUST succeed and return the multiline requestAnimationFrame memory.
    let R::MemoryList { entries } = query(
        &mut c,
        Q::QueryMemories {
            scope: None,
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err("QueryMemories failed".into());
    };
    assert!(
        entries
            .iter()
            .any(|e| e.memory_id == qa_mem_id && e.content.contains("requestAnimationFrame")),
        "expected QA multiline memory in QueryMemories: {entries:?}"
    );

    // Q::LoadSession on a bot session MUST succeed cleanly (exercises handoff & context/cache).
    let bot = create_bot(
        &mut c,
        "QaCompatBot",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        WorkspaceScope::Unbound,
    )?;
    let R::SessionLoaded { snapshot } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert_eq!(snapshot.summary.session_id, sid);

    // Now run a real StartHiringSession -> SendInterviewTurn -> ExtendHiringOffer with
    // `import_interview_summary: true` and verify the multiline interview summary is imported!
    let A::HiringSessionUpdated { session } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "Frontend animation specialist".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: Some(http_id),
        },
    )?
    else {
        return Err("StartHiringSession failed".into());
    };
    let hid = session.hiring_id;
    command(
        &mut c,
        C::SendInterviewTurn {
            hiring_id: hid.clone(),
            text: "How should we schedule `window.requestAnimationFrame`?".into(),
            voice_audio_token: None,
            speak_reply: false,
        },
    )?;
    wait_interview_turns(&mut c, 2)?;

    let A::HiringOfferAccepted { bot: hired, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: CommandId::new(fresh_id()),
            hiring_id: hid,
            display_name: None,
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: true,
        },
    )?
    else {
        return Err("ExtendHiringOffer failed".into());
    };

    let R::MemoryList { entries } = query(
        &mut c,
        Q::QueryMemories {
            scope: Some(MemoryScope::BotExperience {
                bot_id: hired.bot_id.clone(),
            }),
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err("QueryMemories for hired bot failed".into());
    };
    assert!(
        entries
            .iter()
            .any(|e| e.content.contains("requestAnimationFrame") && e.content.contains('\n')),
        "expected imported multiline interview summary for hired bot: {entries:?}"
    );

    let hired_sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: hired.bot_id,
        },
        WorkspaceScope::Unbound,
    )?;
    let R::SessionLoaded { .. } = query(
        &mut c,
        Q::LoadSession {
            session_id: hired_sid,
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession for hired bot failed".into());
    };

    d.stop()
}

/// 2. Poisoned real-secret `MemoryEntry` injected into SQLite: `Q::QueryMemories` and
///    `Q::LoadSession` do NOT brick, return sibling clean memories, and leak zero bytes of the
///    poisoned entry; `ExtendHiringOffer` with a secret-tainted interview transcript succeeds
///    while skipping saving the poisoned `MemoryEntry`.
#[test]
fn d80_2_poisoned_secret_memory_is_isolated_without_bricking_or_leaking_and_offer_skips_poison()
-> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let models_json = r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    let (_tmp, home, _repo) = temp_root("hx-d80-m2-", models_json)?;
    let http = hiring_fixture(
        &home,
        r#"Keep A9!k7$g2@Zt5%Q1h and hex-v374-pelican-project out of logs."#,
    )?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex)?;
    let http_id = hiring_route(&mut c, &http, &codex_b.backend_id, "Security auditor")?;
    let bot = create_bot(
        &mut c,
        "CleanSiblingBot",
        codex_b.backend_id.clone(),
        "gpt-5.4",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let sid = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        WorkspaceScope::Unbound,
    )?;

    // Save a clean sibling memory via the normal wire RPC.
    let A::MemorySaved { entry: clean_entry } = command(
        &mut c,
        C::UpsertMemory {
            memory_id: None,
            scope: MemoryScope::BotExperience {
                bot_id: bot.bot_id.clone(),
            },
            kind: MemoryKind::Convention,
            content: "Always run focused regression checks before finishing.".into(),
            pinned: false,
        },
    )?
    else {
        return Err("UpsertMemory clean failed".into());
    };

    // Inject two poisoned real-secret MemoryEntry rows directly into SQLite `wire_records`.
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let ts = SafeU64::from_u32(1_700_000_100);
    for (poison_scope, poison_text) in [
        (
            MemoryScope::BotExperience {
                bot_id: bot.bot_id.clone(),
            },
            "leaked api key sk-live-poison0123456789abcdef0123456789",
        ),
        (
            MemoryScope::UserPreference,
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.poisonpayload.signature",
        ),
    ] {
        inject_memory_record(
            &db_path,
            &MemoryEntry {
                memory_id: MemoryId::new(fresh_id()),
                scope: poison_scope,
                kind: MemoryKind::Convention,
                source: MemorySource::AutoDistilled,
                content: poison_text.to_owned(),
                provenance: None,
                confidence: 0.9,
                pinned: false,
                supersedes: None,
                tombstoned_at_ms: None,
                undo_deadline_ms: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                source_turn_id: None,
            },
        )?;
    }

    // Q::QueryMemories MUST succeed, return the sibling clean entry, and leak ZERO bytes of poison!
    let R::MemoryList { entries } = query(
        &mut c,
        Q::QueryMemories {
            scope: None,
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err("QueryMemories bricked on poisoned entry".into());
    };
    assert!(
        entries.iter().any(|e| e.memory_id == clean_entry.memory_id),
        "expected clean sibling memory to survive poisoned row: {entries:?}"
    );
    let serialized = serde_json::to_string(&entries)?;
    assert!(!serialized.contains("sk-live-poison"));
    assert!(!serialized.contains("eyJhbGciOiJIUzI1NiJ9"));
    assert!(!serialized.contains("poisonpayload"));

    // Q::LoadSession (which computes context usage via turns/handoff & context/cache) MUST NOT brick!
    let R::SessionLoaded { snapshot } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid,
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("LoadSession bricked on poisoned entry".into());
    };
    let snap_json = serde_json::to_string(&snapshot)?;
    assert!(!snap_json.contains("sk-live-poison"));
    assert!(!snap_json.contains("eyJhbGciOiJIUzI1NiJ9"));

    // ExtendHiringOffer with a secret-tainted interview transcript MUST succeed while writing
    // ZERO poisoned MemoryEntry rows for the new bot!
    let A::HiringSessionUpdated { session } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "Security auditor".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: Some(http_id),
        },
    )?
    else {
        return Err("StartHiringSession failed".into());
    };
    let hid = session.hiring_id;
    command(
        &mut c,
        C::SendInterviewTurn {
            hiring_id: hid.clone(),
            text: "How should we handle runtime configuration?".into(),
            voice_audio_token: None,
            speak_reply: false,
        },
    )?;
    wait_interview_turns(&mut c, 2)?;

    let A::HiringOfferAccepted { bot: hired, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: CommandId::new(fresh_id()),
            hiring_id: hid,
            display_name: None,
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: true,
        },
    )?
    else {
        return Err(
            "ExtendHiringOffer should succeed even when interview excerpt is tainted".into(),
        );
    };

    // Verify directly in SQLite that 0 MemoryEntry rows were written for `hired.bot_id`!
    let conn = Connection::open(&db_path)?;
    let mut stmt = conn.prepare("SELECT body FROM wire_records WHERE kind='MemoryEntry'")?;
    let rows: Vec<MemoryEntry> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|raw| serde_json::from_str::<MemoryEntry>(&raw))
        .collect::<serde_json::Result<Vec<_>>>()?;
    assert!(
        !rows.iter().any(|m| m.scope
            == MemoryScope::BotExperience {
                bot_id: hired.bot_id.clone()
            }),
        "INV-D80-01: secret-tainted interview summary MUST NOT be written to wire_records"
    );

    d.stop()
}

/// 3. `Error::KeychainUnavailable` in wire commands (including `SaveSpeechConfig` when
///    `vault.read_at` returns `KeychainUnavailable`) returns `ErrorCode::BackendUnavailable`
///    with `"Keychain storage unavailable"` (never `Internal` or `Unauthorized`).
#[test]
fn d80_3_keychain_unavailable_maps_to_backend_unavailable_including_save_speech_config() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d80-kc-", r#"{"models":[]}"#)?;

    struct ReadUnavailableStore {
        stored: Mutex<HashMap<Uuid, Vec<u8>>>,
        remove_calls: Arc<AtomicUsize>,
    }
    impl SecretStore for ReadUnavailableStore {
        fn put(&self, id: Uuid, bytes: &[u8]) -> hex_daemon::Result<()> {
            self.stored
                .lock()
                .map_err(|_| Error::KeychainUnavailable)?
                .insert(id, bytes.to_vec());
            Ok(())
        }
        fn read(&self, _: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
            Err(Error::KeychainUnavailable)
        }
        fn remove(&self, id: Uuid) -> hex_daemon::Result<()> {
            self.remove_calls.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut map) = self.stored.lock() {
                map.remove(&id);
            }
            Ok(())
        }
    }

    let remove_calls = Arc::new(AtomicUsize::new(0));
    let store = ReadUnavailableStore {
        stored: Mutex::new(HashMap::new()),
        remove_calls: Arc::clone(&remove_calls),
    };
    let d = Daemon::start_with_store(&home, store)?;
    let mut c = d.client()?;
    let epoch = match c.ping(ClientFrame::Ping { seq: 1 })? {
        ServerFrame::Pong {
            daemon_instance_epoch,
            ..
        } => daemon_instance_epoch.get(),
        other => return Err(format!("unexpected ping reply: {other:?}").into()),
    };

    let A::SpeechCredentialPrepared { challenge } = command(
        &mut c,
        C::PrepareSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
    )?
    else {
        return Err("expected SpeechCredentialPrepared".into());
    };
    let binding_digest = sha256_json(&challenge)?;
    let receipt_uuid = Uuid::parse_str(challenge.credential_receipt_id.as_str())?;
    let sealed = seal_deposit(
        &KEY,
        epoch,
        challenge.credential_receipt_id.as_str(),
        binding_digest,
        b"d80-speech-api-key-0123456789",
    )?;
    let (raw_json, reply) = raw_deposit(&d.sock, &KEY, receipt_uuid, binding_digest, &sealed)?;
    assert!(
        matches!(reply, Reply::CredentialDeposited { .. }),
        "expected CredentialDeposited, got {raw_json}"
    );

    // SaveSpeechConfig reads via `vault.read_at` which returns `Error::KeychainUnavailable`.
    // Wire layer MUST return `BackendUnavailable` with `"Keychain storage unavailable"`.
    let frame = c.ping(cmd_frame(C::SaveSpeechConfig {
        receipt_id: Some(challenge.credential_receipt_id),
        patch: SpeechConfigPatch::default(),
    }))?;
    match frame {
        ServerFrame::Error { error, .. } => {
            assert_eq!(
                error.code,
                ErrorCode::BackendUnavailable,
                "INV-D80-04: KeychainUnavailable MUST map to BackendUnavailable, got {error:?}"
            );
            assert_eq!(
                error.message, "Keychain storage unavailable",
                "INV-D80-04: expected exact KeychainUnavailable message, got {error:?}"
            );
        }
        other => {
            return Err(format!("expected ServerFrame::Error, got {other:?}").into());
        }
    }
    assert!(
        remove_calls.load(Ordering::Acquire) >= 1,
        "SaveSpeechConfig must retire the vault key on KeychainUnavailable"
    );

    d.stop()
}

/// 4. Hiring with a Tier 2 route whose `r.model == "default"` resolves to the backend's real
///    first non-demo model in BOTH `StartHiringSession` (`recommended_model_id`) AND
///    `ExtendHiringOffer` (created fallback chain slot `model_id`).
#[test]
fn d80_4_hiring_default_route_resolves_real_non_demo_model_in_start_and_offer() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let models_json = r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    let (_tmp, home, _repo) = temp_root("hx-d80-hire-", models_json)?;
    let http = hiring_fixture(&home, "Ready to work.")?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let codex_b = wait_backend(&mut c, Agent::Codex)?;
    let http_id = hiring_route(
        &mut c,
        &http,
        &codex_b.backend_id,
        "Rust backend specialist",
    )?;
    assert!(
        codex_b.available_models.iter().any(|m| m == "gpt-5.4"),
        "expected gpt-5.4 in Codex available_models: {:?}",
        codex_b.available_models
    );

    // Path A: StartHiringSession -> candidate.recommended_model_id resolves `"default"` -> `"gpt-5.4"`.
    let A::HiringSessionUpdated { session } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "Rust backend specialist".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?
    else {
        return Err("StartHiringSession failed".into());
    };
    let cand = session
        .current_candidate
        .as_ref()
        .ok_or("missing current_candidate")?;
    assert_eq!(cand.recommended_backend_id.as_ref(), Some(&http_id));
    assert_eq!(
        cand.recommended_model_id.as_deref(),
        Some("gpt-5.4"),
        "INV-D80-07: StartHiringSession must resolve Tier 2 default route to real non-demo model"
    );

    let A::HiringOfferAccepted { bot: bot_a, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: CommandId::new(fresh_id()),
            hiring_id: session.hiring_id,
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
        return Err("ExtendHiringOffer A failed".into());
    };

    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let load_chain = |chain_id: &str| -> Test<FallbackChain> {
        let conn = Connection::open(&db_path)?;
        let raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='FallbackChain' AND id=?1",
            [chain_id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&raw)?)
    };
    let chain_a = load_chain(bot_a.fallback_chain_id.as_str())?;
    assert_eq!(chain_a.slots.len(), 1);
    assert_eq!(chain_a.slots[0].backend_id, http_id);
    assert_eq!(
        chain_a.slots[0].model_id, "gpt-5.4",
        "INV-D80-07: offered bot chain must bind real non-demo model"
    );

    // Path B: Clear candidate's recommended_model_id in SQLite so ExtendHiringOffer MUST use its
    // own `fallback_route` resolved via `resolve_offer_model`, proving both call sites work!
    let A::HiringSessionUpdated { session: sess_b } = command(
        &mut c,
        C::StartHiringSession {
            role_intent: "Systems QA specialist".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        },
    )?
    else {
        return Err("StartHiringSession B failed".into());
    };
    {
        let conn = Connection::open(&db_path)?;
        let raw: String = conn.query_row(
            "SELECT profile_json FROM hiring_candidates WHERE hiring_id=?1",
            [sess_b.hiring_id.as_str()],
            |r| r.get(0),
        )?;
        let mut profile: protocol::HiringCandidateProfile = serde_json::from_str(&raw)?;
        profile.recommended_model_id = None;
        conn.execute(
            "UPDATE hiring_candidates SET profile_json=?1 WHERE hiring_id=?2",
            params![serde_json::to_string(&profile)?, sess_b.hiring_id.as_str()],
        )?;
    }
    let A::HiringOfferAccepted { bot: bot_b, .. } = command(
        &mut c,
        C::ExtendHiringOffer {
            command_id: CommandId::new(fresh_id()),
            hiring_id: sess_b.hiring_id,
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
        return Err("ExtendHiringOffer B failed".into());
    };
    let chain_b = load_chain(bot_b.fallback_chain_id.as_str())?;
    assert_eq!(chain_b.slots.len(), 1);
    assert_eq!(chain_b.slots[0].backend_id, http_id);
    assert_eq!(
        chain_b.slots[0].model_id, "gpt-5.4",
        "INV-D80-07: ExtendHiringOffer fallback_route must resolve default to real non-demo model"
    );

    d.stop()
}

/// 5. `resolve_live` (both `ConfirmResume` and `Abandon`) appends the human-review `SystemNotice`
///    with `code == None` (`NoticeSeverity::Info` for confirm, `NoticeSeverity::Warning` for
///    cancel).
#[test]
fn d80_5_resolve_live_human_review_notices_have_code_none_and_expected_severity() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d80-review-", r#"{"models":[]}"#)?;

    let agy_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
emit() { printf '%s\n' "$1"; }
ans() {
  IFS= read -r resp || exit 90
  case "$resp" in
    *'"optionId":"allow-once"'*) echo allow ;;
    *) echo deny ;;
  esac
}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      ;;
    *'"method":"session/new"'*)
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-d80-rev","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      opts='[{"kind":"allow_once","optionId":"allow-once"},{"kind":"reject_once","optionId":"reject-once"}]'
      emit '{"jsonrpc":"2.0","id":"p-crash","method":"session/request_permission","params":{"sessionId":"agy-d80-rev","toolCall":{"kind":"edit","toolCallId":"tc-d80-crash","rawInput":{"Path":"crash.txt","Content":"partial\n","Overwrite":true},"locations":[{"path":"crash.txt"}],"content":[{"type":"diff","newText":"partial\n"}]},"options":'"$opts"'}}'
      if [ "$(ans)" = "allow" ]; then printf 'partial\n' > crash.txt; fi
      exit 7
      ;;
  esac
done
"##;
    write_exec(&home.join(".local/bin/agy"), agy_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy)?;
    let scope = bind_workspace(&mut c, &repo)?;
    let bot = create_bot(
        &mut c,
        "ReviewBot",
        agy_b.backend_id,
        "neon",
        ToolPermissionProfile::StandardWorkspace,
    )?;

    let cases = [
        (
            RecoveryHumanDecision::ConfirmResume,
            "Human review sealed the unknown write. Continue with fresh input.",
            NoticeSeverity::Info,
        ),
        (
            RecoveryHumanDecision::Abandon,
            "Human review cancelled the turn. The write outcome remains unknown.",
            NoticeSeverity::Warning,
        ),
    ];

    for (decision, expected_msg, expected_severity) in cases {
        let sid = create_session(
            &mut c,
            SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            scope.clone(),
        )?;
        set_l1(&mut c, &sid)?;
        let turn_id = send_msg(&mut c, &sid, "TRIGGER_MID_WRITE_CRASH", vec![])?[0].clone();
        let (aid, approval_entry, _) = wait_approval(&mut c, &sid, &[])?;
        resolve_approval(
            &mut c,
            &sid,
            &aid,
            &approval_entry,
            ToolApprovalResolution::ApprovedOnce,
        )?;
        let _settled = wait_snapshot_settled(&mut c, &sid)?;

        let R::NeedsYouList { entries } = query(
            &mut c,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        )?
        else {
            return Err("ListNeedsYou failed".into());
        };
        let rec_entry = entries
            .into_iter()
            .find(|e| {
                matches!(
                    &e.detail,
                    NeedsYouDetail::RecoveryCheckpoint { entry }
                        if entry.session_id == sid && entry.turn_id == turn_id
                )
            })
            .ok_or("expected RecoveryCheckpoint in ListNeedsYou")?;

        resolve_recovery(&mut c, &rec_entry, decision)?;

        let R::SessionLoaded { snapshot } = query(
            &mut c,
            Q::LoadSession {
                session_id: sid,
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("LoadSession after resolve_recovery failed".into());
        };
        let notice = snapshot
            .entries
            .iter()
            .find_map(|e| match &e.kind {
                TimelineEntryKind::SystemNotice {
                    code,
                    message,
                    severity,
                } if message == expected_msg => Some((*code, *severity)),
                _ => None,
            })
            .ok_or_else(|| {
                format!(
                    "missing expected human-review notice `{expected_msg}` in {:?}",
                    snapshot.entries
                )
            })?;
        assert_eq!(
            notice.0, None,
            "INV-D80-08: human-review notice must have code == None"
        );
        assert_eq!(
            notice.1, expected_severity,
            "INV-D80-08: unexpected severity for {decision:?}"
        );
    }

    d.stop()
}
