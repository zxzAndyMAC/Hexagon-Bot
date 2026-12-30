//! D78 Zero-Defect Cure Integration Regression Suite (`INV-D78-01..10`).
//!
//! Covers:
//! 1. `INV-D78-01` & `INV-D78-02`: `DepositCredential` error split (`Reply::KeychainUnavailable`
//!    for OS Keychain failure vs `Reply::Rejected` for tampered AEAD / binding digest).
//! 2. `D78-P0-2`: Zero-API Tier 2 Hiring passes `model_reasoning_effort="low"` when supported,
//!    safely falls back to `None` when unsupported, and prepends the concise no-tools JSON prompt.
//! 3. `INV-D78-05`:
//!    - Zero-spawn pre-launch abort cleans `Pending` shadow record, writes 0 `TurnShadowInterrupted`,
//!      and leaves sibling session on the same workspace unblocked.
//!    - Real mid-execution crash with unresolved direct write writes `TurnShadowInterrupted` and
//!      synchronously surfaces in runtime `ListNeedsYou` (0 restart!) while locking sibling sessions
//!      until explicit human Confirm unlock.
//!    - Tail text preservation on post-tool crash (`Some(self.output.clone())`) and ACP
//!      `Stop::Truncated` (`max_tokens`) convergence with non-empty text vs failure on empty text.
//! 4. `INV-D78-09`: True on-disk IDE refresh signal (`digest: Some("settled")`) with exact same
//!    `call_id`, 0 duplicate tool cards, and 0 extra timeline messages for both Agy (`gemini.rs`)
//!    and Codex (`codex_app_server.rs`), while `"failed"`/`"cancelled"` never emit `"settled"`.

use hex_daemon::{
    Error,
    auth::AppKey,
    platform::{Agent, SecretStore},
    transport::{Client, HostServices, Reply, Request, serve_host, serve_with_store},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, AttachmentToken, AutonomyTier,
    BackendDispatchReadiness, BackendId, BackendUiPrimaryState, ClientFrame, CommandRequest as C,
    CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth, NeedsYouDecision,
    NeedsYouDetail, NeedsYouEntry, QueryRequest as Q, QueryResponse as R, RecoveryHumanDecision,
    ServerFrame, SessionId, SessionPermissionMode, SessionTarget, SpeechCredentialProvider,
    StreamDeltaEvent, StreamPayload, StreamTopic, TimelineEntryKind, ToolApprovalId,
    ToolApprovalResolution, ToolExecutionStatus, ToolPermissionProfile, TurnId, TurnState,
    WorkspaceScope,
};
use ring::{
    aead,
    digest::{SHA256, digest as ring_sha256},
    hkdf,
};
use rusqlite::Connection;
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::Mutex,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [78; 32];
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
    let repo = private_dir(&home, "repo-d78")?;
    fs::write(repo.join("README.md"), "hello-d78\n")?;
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
    let decision = C::ResolveToolApproval {
        session_id: sid.clone(),
        approval_id: aid.clone(),
        resolution,
        note: None,
        host_approval_receipt_id: Some(receipt),
    };
    command(c, decision.clone())?;
    // INV-V410-SEC7-06: a fresh request ID cannot replay the consumed receipt.
    assert!(matches!(
        c.ping(cmd_frame(decision))?,
        ServerFrame::Error { .. }
    ));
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
    let nonce = [7u8; 12];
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

fn read_wire_frame(stream: &mut UnixStream) -> Test<Option<ServerFrame>> {
    let mut hdr = [0u8; 4];
    match stream.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

fn open_session_delta_stream(sock: &Path, session_id: &SessionId) -> Test<UnixStream> {
    let mut stream = UnixStream::connect(sock)?;
    let app_key = AppKey::new(KEY);
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client_nonce = [0x24u8; 32];
    stream.write_all(&[app_key.prove(&nonce), client_nonce].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;

    let frame = ClientFrame::Subscribe {
        subscription_id: fresh_id().into(),
        topic: StreamTopic::SessionTimeline {
            session_id: session_id.clone(),
        },
        since_seq: None,
    };
    let bytes = serde_json::to_vec(&frame)?;
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)?;
    stream.set_read_timeout(Some(Duration::from_millis(80)))?;
    // Drain initial SubscriptionAck
    let _ = read_wire_frame(&mut stream)?;
    Ok(stream)
}

fn collect_tool_events(
    stream: &mut UnixStream,
    budget: Duration,
) -> Vec<protocol::ToolReceiptSummary> {
    let deadline = Instant::now() + budget;
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match read_wire_frame(stream) {
            Ok(Some(ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::ToolEvent { receipt, .. },
                    },
                ..
            })) => {
                out.push(receipt);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => break,
        }
    }
    out
}

/// INV-D78-02: `DepositCredential` returns exact JSON `"KeychainUnavailable"` when the underlying
/// Keychain store fails with `Error::KeychainUnavailable`, while tampered AEAD or binding digest
/// STILL returns `Reply::Rejected`.
#[test]
fn d78_1_deposit_credential_splits_keychain_unavailable_from_crypto_rejected() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d78-kc-", r#"{"models":[]}"#)?;

    struct AlwaysUnavailableStore;
    impl SecretStore for AlwaysUnavailableStore {
        fn put(&self, _: Uuid, _: &[u8]) -> hex_daemon::Result<()> {
            Err(Error::KeychainUnavailable)
        }
        fn read(&self, _: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
            Err(Error::KeychainUnavailable)
        }
        fn remove(&self, _: Uuid) -> hex_daemon::Result<()> {
            Err(Error::KeychainUnavailable)
        }
    }

    let d = Daemon::start_with_store(&home, AlwaysUnavailableStore)?;
    let mut c = d.client()?;
    let epoch = match c.ping(ClientFrame::Ping { seq: 1 })? {
        ServerFrame::Pong {
            daemon_instance_epoch,
            ..
        } => daemon_instance_epoch.get(),
        other => return Err(format!("unexpected ping reply: {other:?}").into()),
    };

    let prepare = |client: &mut Client| -> Test<protocol::SpeechCredentialChallenge> {
        let A::SpeechCredentialPrepared { challenge } = command(
            client,
            C::PrepareSpeechCredential {
                provider: SpeechCredentialProvider::DoubaoSpeech,
            },
        )?
        else {
            return Err("expected SpeechCredentialPrepared".into());
        };
        Ok(challenge)
    };

    // Case A: Valid AEAD + valid binding_digest -> KeychainUnavailable!
    let ch1 = prepare(&mut c)?;
    let d1 = sha256_json(&ch1)?;
    let receipt_uuid1 = Uuid::parse_str(ch1.credential_receipt_id.as_str())?;
    let sealed_ok = seal_deposit(
        &KEY,
        epoch,
        ch1.credential_receipt_id.as_str(),
        d1,
        b"d78-valid-secret-key-0123456789",
    )?;
    let (raw_json, reply) = raw_deposit(&d.sock, &KEY, receipt_uuid1, d1, &sealed_ok)?;
    assert_eq!(raw_json, "\"KeychainUnavailable\"");
    assert!(matches!(reply, Reply::KeychainUnavailable));

    // Case B: Tampered AEAD ciphertext -> MUST return Reply::Rejected (INV-D78-02)!
    let ch2 = prepare(&mut c)?;
    let d2 = sha256_json(&ch2)?;
    let receipt_uuid2 = Uuid::parse_str(ch2.credential_receipt_id.as_str())?;
    let mut tampered = seal_deposit(
        &KEY,
        epoch,
        ch2.credential_receipt_id.as_str(),
        d2,
        b"d78-valid-secret-key-0123456789",
    )?;
    if let Some(last) = tampered.last_mut() {
        *last ^= 0xff;
    }
    let (_, reply_tampered) = raw_deposit(&d.sock, &KEY, receipt_uuid2, d2, &tampered)?;
    assert!(
        matches!(reply_tampered, Reply::Rejected),
        "INV-D78-02: tampered AEAD MUST return Reply::Rejected"
    );

    // Case C: Wrong binding_digest -> MUST return Reply::Rejected (INV-D78-02)!
    let ch3 = prepare(&mut c)?;
    let mut bad_digest = [0u8; 32];
    bad_digest[0] = 0xaa;
    let receipt_uuid3 = Uuid::parse_str(ch3.credential_receipt_id.as_str())?;
    let sealed_bad_digest = seal_deposit(
        &KEY,
        epoch,
        ch3.credential_receipt_id.as_str(),
        bad_digest,
        b"d78-valid-secret-key-0123456789",
    )?;
    let (_, reply_bad_digest) =
        raw_deposit(&d.sock, &KEY, receipt_uuid3, bad_digest, &sealed_bad_digest)?;
    assert!(
        matches!(reply_bad_digest, Reply::Rejected),
        "INV-D78-02: wrong binding_digest MUST return Reply::Rejected"
    );

    d.stop()
}

/// D78-P0-2: Zero-API Tier 2 Hiring passes `model_reasoning_effort="low"` when supported by the
/// model under the old contract. INV-TOS-02 now forbids background native hiring in both cases.
#[test]
fn d78_2_zero_api_tier2_hiring_passes_low_effort_and_falls_back_when_unsupported() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());

    for (supports_low, label) in [(true, "supported"), (false, "unsupported")] {
        let models_json = if supports_low {
            r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}"#
        } else {
            r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[]}]}"#
        };
        let (_tmp, home, _repo) = temp_root(&format!("hx-d78-hire-{label}-"), models_json)?;
        let args_log = home.join("codex-hire-args.log");
        let prompt_log = home.join("codex-hire-prompt.log");

        let codex_script = format!(
            r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$#" = 1 ] && [ "$1" = "--help" ]; then echo app-server; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
printf '%s\n' "$*" > "{args_log}"
emit() {{ printf '%s\n' "$1"; }}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"id":'"$rid"',"result":{{"serverInfo":{{"name":"codex","version":"0.177.4"}}}}}}'
      ;;
    *'"method":"thread/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"id":'"$rid"',"result":{{"thread":{{"id":"th-hire"}}}}}}'
      ;;
    *'"method":"turn/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '%s\n' "$line" > "{prompt_log}"
      emit '{{"id":'"$rid"',"result":{{"turn":{{"id":"tu-hire"}}}}}}'
      emit '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-hire","turnId":"tu-hire","itemId":"m1","delta":"{{\"display_name\":\"Swift Hire\",\"work_soul_summary\":\"Fast reviewer\",\"work_soul_markdown\":\"# Mission\\nReview PRs\",\"persona_style_markdown\":\"Concise\",\"recommended_skills\":[],\"recommended_mcp_servers\":[]}}"}}}}'
      emit '{{"method":"turn/completed","params":{{"threadId":"th-hire","turn":{{"id":"tu-hire","status":"completed"}}}}}}'
      ;;
  esac
done
"##,
            args_log = args_log.display(),
            prompt_log = prompt_log.display()
        );
        write_exec(&home.join(".local/bin/codex"), &codex_script)?;

        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let codex = wait_backend(&mut c, Agent::Codex)?;
        let start = |preferred_backend_id| C::StartHiringSession {
            role_intent: "Fast Rust reviewer".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id,
        };
        let no_inference = || -> Test {
            assert!(
                !args_log.try_exists()? && !prompt_log.try_exists()?,
                "{label}"
            );
            Ok(())
        };
        let A::HiringSessionUpdated { session } = command(&mut c, start(None))? else {
            return Err("expected HiringSessionUpdated".into());
        };
        let profile = session.current_candidate.ok_or("missing local candidate")?;
        assert_eq!(profile.ordinal, 1);
        assert_eq!(profile.display_name, "Systems architect 1");
        assert_eq!(
            profile.work_soul_summary,
            "Map interfaces, constraints and trade-offs before choosing a design. Fast Rust reviewer"
        );
        assert!(profile.work_soul_markdown.contains("Fast Rust reviewer"));
        assert!(profile.recommended_backend_id.is_none() && profile.recommended_model_id.is_none());
        no_inference()?;
        let ServerFrame::Error { error, .. } = c.ping(cmd_frame(start(Some(codex.backend_id))))?
        else {
            return Err("native hiring must be unavailable".into());
        };
        assert_eq!(error.code, protocol::ErrorCode::BackendUnavailable);
        assert!(error.message.contains("API key"));
        no_inference()?;
        d.stop()?;
    }
    Ok(())
}

/// INV-D78-05 (Part A & B) + Tail Text Preservation + ACP `Stop::Truncated`:
/// - Zero-spawn pre-launch abort (staged image rejected by Agy `build_native_prompt_payload` BEFORE
///   spawning any child process) leaves 0 `TurnShadowInterrupted` rows and sibling session UNBLOCKED!
/// - Real mid-execution crash with unresolved direct write writes `TurnShadowInterrupted` and
///   synchronously surfaces in runtime `ListNeedsYou` WITHOUT daemon restart, locking sibling
///   session until explicit human Confirm unlock!
/// - Post-tool crash preserves streamed assistant tail text (`Some(self.output.clone())`)!
/// - ACP `stopReason: "max_tokens"` (`Stop::Truncated`) converges cleanly preserving text when
///   non-empty, and fails cleanly when empty!
#[test]
fn d78_3_zero_spawn_abort_runtime_needs_you_tail_text_and_acp_truncated() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d78-p04-", r#"{"models":[]}"#)?;
    let spawn_marker = home.join("agy-spawned.count");

    let agy_script = format!(
        r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "agy 1.4.2"; exit 0; fi
if [ "$1" = "models" ]; then printf 'neon\tNeon\n'; exit 0; fi
echo spawned >> "{spawn_marker}"
emit() {{ printf '%s\n' "$1"; }}
ans() {{
  IFS= read -r resp || exit 90
  case "$resp" in
    *'"optionId":"allow-once"'*) echo allow ;;
    *) echo deny ;;
  esac
}}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      emit '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      emit '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"agy-d78-p04","modes":{{"currentModeId":"default","availableModes":[{{"id":"default"}},{{"id":"plan"}}]}}}}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"jsonrpc":"2.0","id":'"$rid"',"result":{{}}}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      opts='[{{"kind":"allow_once","optionId":"allow-once"}},{{"kind":"reject_once","optionId":"reject-once"}}]'
      case "$line" in
        *TRUNCATED_WITH_TEXT*)
          emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-d78-p04","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Partial answer preserved on max_tokens"}}}}}}}}'
          emit '{{"jsonrpc":"2.0","id":'"$pid"',"result":{{"stopReason":"max_tokens"}}}}'
          ;;
        *TRUNCATED_EMPTY*)
          emit '{{"jsonrpc":"2.0","id":'"$pid"',"result":{{"stopReason":"max_tokens"}}}}'
          ;;
        *POST_TOOL_TAIL_CRASH*)
          emit '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-d78-p04","toolCall":{{"kind":"edit","toolCallId":"tc-tail","rawInput":{{"Path":"tail.txt","Content":"tail-ok\n","Overwrite":true}},"locations":[{{"path":"tail.txt"}}],"content":[{{"type":"diff","newText":"tail-ok\n"}}]}},"options":'"$opts"'}}}}'
          if [ "$(ans)" = "allow" ]; then printf 'tail-ok\n' > tail.txt; fi
          emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-d78-p04","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-tail","status":"completed"}}}}}}'
          emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-d78-p04","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Preserved 530-char style tail summary before exit"}}}}}}}}'
          sleep 0.05
          exit 6
          ;;
        *UNRESOLVED_MID_WRITE_CRASH*)
          emit '{{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{{"sessionId":"agy-d78-p04","toolCall":{{"kind":"edit","toolCallId":"tc-crash","rawInput":{{"Path":"crash.txt","Content":"partial\n","Overwrite":true}},"locations":[{{"path":"crash.txt"}}],"content":[{{"type":"diff","newText":"partial\n"}}]}},"options":'"$opts"'}}}}'
          if [ "$(ans)" = "allow" ]; then printf 'partial\n' > crash.txt; fi
          exit 7
          ;;
        *)
          emit '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-d78-p04","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"sibling-healthy"}}}}}}}}'
          emit '{{"jsonrpc":"2.0","id":'"$pid"',"result":{{"stopReason":"end_turn"}}}}'
          ;;
      esac
      ;;
  esac
done
"##,
        spawn_marker = spawn_marker.display()
    );
    write_exec(&home.join(".local/bin/agy"), &agy_script)?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy)?;
    let scope = bind_workspace(&mut c, &repo)?;
    let bot = create_bot(
        &mut c,
        "AgyCure",
        agy_b.backend_id.clone(),
        "neon",
        ToolPermissionProfile::StandardWorkspace,
    )?;

    // Part A: Zero-spawn pre-launch abort!
    // Create a bot whose fallback chain has two Ready slots for the same (backend_id, model_id)
    // with differing `permission_profile` so:
    // 1. `SendMessage` accepts the turn and `Host::prepare` succeeds,
    // 2. `begin_turn_shadow_checkpoint(true)` persists `Pending` shadow record (`pre` increments),
    // 3. `native_plan(&route)` -> `policy(db, &lane)` rejects with `Error::Denied` BEFORE
    //    spawning any child process,
    // 4. `finish_turn_shadow_checkpoint(true, "native_pre_launch_aborted")` cleans `Pending`
    //    without writing `TurnShadowInterrupted` (`post` increments, `interrupted` stays flat!).
    let A::FallbackChainSaved { mut chain } = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "pre-abort-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: agy_b.backend_id.clone(),
                model_id: "neon".into(),
                effort: None,
                permission_profile: Some("controlled_approval".into()),
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot: pre_bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "PreAbortBot".into(),
            color_token: "accent".into(),
            soul_markdown: "Pre-launch abort test bot.".into(),
            fallback_chain_id: chain.chain_id.clone(),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    // Inject a conflicting permission_profile slot for the same (backend_id, model_id) so
    // `SendMessage` and `Host::prepare` + `begin_turn_shadow_checkpoint(true)` succeed, then
    // `native_plan` -> `policy(db, &lane)` fails with `Error::Denied` BEFORE spawning any child.
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    {
        chain.slots.push(FallbackSlot {
            backend_id: agy_b.backend_id.clone(),
            model_id: "neon".into(),
            effort: None,
            permission_profile: Some("read_only".into()),
            health: FallbackSlotHealth::Ready,
        });
        let conn = Connection::open(&db_path)?;
        conn.execute(
            "UPDATE wire_records SET body=?1 WHERE kind='FallbackChain' AND id=?2",
            rusqlite::params![serde_json::to_string(&chain)?, chain.chain_id.as_str()],
        )?;
    }
    let sid_pre = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: pre_bot.bot_id,
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_pre)?;
    let (pre_before, post_before, int_before) = hex_daemon::transport::shadow_checkpoint_counters();
    let _ = send_msg(&mut c, &sid_pre, "PRE_LAUNCH_ABORT_PLAN", vec![])?;
    let snap_pre = wait_snapshot_settled(&mut c, &sid_pre)?;
    let (pre_after, post_after, int_after) = hex_daemon::transport::shadow_checkpoint_counters();
    assert!(
        snap_pre.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::StaleAttemptEpoch | ErrorCode::PolicyHardRefusal),
                ..
            }
        )),
        "expected pre-launch abort SystemNotice: {:?}",
        snap_pre.entries
    );
    assert!(
        pre_after > pre_before && post_after > post_before && int_after == int_before,
        "shadow boundary must run Pre + clean Post with 0 Interrupted on zero-spawn abort: before=({pre_before},{post_before},{int_before}) after=({pre_after},{post_after},{int_after})"
    );
    assert!(
        !spawn_marker.exists(),
        "pre-launch failure must NOT spawn any native child process"
    );
    let conn = Connection::open(&db_path)?;
    let interrupted_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM wire_records WHERE kind='TurnShadowInterrupted'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        interrupted_count, 0,
        "INV-D78-05: zero-spawn pre-launch abort MUST NOT persist TurnShadowInterrupted"
    );

    // Sibling session on the SAME workspace must work with 0 Conflict!
    let sid_ok = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_ok)?;
    let t_sib = send_msg(&mut c, &sid_ok, "PING_AFTER_ZERO_SPAWN_ABORT", vec![])?[0].clone();
    let snap_sib = wait_snapshot_settled(&mut c, &sid_ok)?;
    assert!(snap_sib.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if *turn_id == t_sib && text.contains("sibling-healthy")
    )));

    // Part B: ACP Stop::Truncated (max_tokens) with non-empty text vs empty text.
    let t_trunc_ok = send_msg(&mut c, &sid_ok, "TRUNCATED_WITH_TEXT", vec![])?[0].clone();
    let snap_trunc_ok = wait_snapshot_settled(&mut c, &sid_ok)?;
    assert!(
        snap_trunc_ok.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { turn_id, text, .. }
                if *turn_id == t_trunc_ok
                    && text.contains("Partial answer preserved on max_tokens")
        )),
        "ACP Stop::Truncated with non-empty text must converge cleanly preserving text: {:?}",
        snap_trunc_ok.entries
    );
    let t_trunc_empty = send_msg(&mut c, &sid_ok, "TRUNCATED_EMPTY", vec![])?[0].clone();
    let snap_trunc_empty = wait_snapshot_settled(&mut c, &sid_ok)?;
    assert!(
        !snap_trunc_empty.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == t_trunc_empty
        )),
        "empty Stop::Truncated must NOT fabricate an AssistantMessage"
    );

    // Part C: Tail text preservation on post-tool crash!
    let sid_tail = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_tail)?;
    let t_tail = send_msg(&mut c, &sid_tail, "POST_TOOL_TAIL_CRASH", vec![])?[0].clone();
    let (aid_tail, entry_tail, _) = wait_approval(&mut c, &sid_tail, &[])?;
    resolve_approval(
        &mut c,
        &sid_tail,
        &aid_tail,
        &entry_tail,
        ToolApprovalResolution::ApprovedOnce,
    )?;
    let snap_tail = wait_snapshot_settled(&mut c, &sid_tail)?;
    assert!(
        snap_tail.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { turn_id, text, tool_receipts, .. }
                if *turn_id == t_tail
                    && text.contains("Preserved 530-char style tail summary")
                    && !tool_receipts.is_empty()
        )),
        "post-tool crash must preserve already-streamed tail text alongside settled tool cards: {:?}",
        snap_tail.entries
    );

    // Part D: Real mid-execution crash -> TurnShadowInterrupted + synchronous runtime NeedsYou (NO restart!)
    let sid_crash = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_crash)?;
    let t_crash = send_msg(&mut c, &sid_crash, "UNRESOLVED_MID_WRITE_CRASH", vec![])?[0].clone();
    let (aid_crash, entry_crash, _) = wait_approval(&mut c, &sid_crash, &[])?;
    resolve_approval(
        &mut c,
        &sid_crash,
        &aid_crash,
        &entry_crash,
        ToolApprovalResolution::ApprovedOnce,
    )?;
    let _snap_crash = wait_snapshot_settled(&mut c, &sid_crash)?;

    // WITHOUT restarting daemon, ListNeedsYou MUST immediately surface RecoveryCheckpoint item!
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
                    if entry.session_id == sid_crash && entry.turn_id == t_crash
            )
        })
        .ok_or("INV-D78-05: runtime ListNeedsYou must immediately surface RecoveryCheckpoint without restart")?;

    // Sibling session MUST be blocked while TurnShadowInterrupted is active.
    let sid_blocked = create_session(
        &mut c,
        SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        },
        scope.clone(),
    )?;
    set_l1(&mut c, &sid_blocked)?;
    let _ = send_msg(&mut c, &sid_blocked, "SHOULD_BE_LOCKED", vec![])?;
    let snap_blocked = wait_snapshot_settled(&mut c, &sid_blocked)?;
    assert!(
        snap_blocked.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::Conflict),
                ..
            }
        )),
        "sibling session must remain locked with Conflict until human Confirm: {:?}",
        snap_blocked.entries
    );

    // Human Confirm unlock immediately lifts workspace isolation.
    resolve_recovery(&mut c, &rec_entry, RecoveryHumanDecision::ConfirmResume)?;
    let t_unlocked = send_msg(&mut c, &sid_blocked, "PING_AFTER_UNLOCK", vec![])?[0].clone();
    let snap_unlocked = wait_snapshot_settled(&mut c, &sid_blocked)?;
    assert!(snap_unlocked.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, .. }
            if *turn_id == t_unlocked && text.contains("sibling-healthy")
    )));
    d.stop()
}

fn direct_fixture() -> Test<(TempDir, PathBuf, PathBuf)> {
    let models_json = r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    let (tmp, home, repo) = temp_root("hx-d78-settled-", models_json)?;

    // Agy mock: tc-ok completes after writing disk; tc-fail fails (must NOT emit digest="settled").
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
      emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-d78-set","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"jsonrpc":"2.0","id":'"$rid"',"result":{}}'
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      case "$line" in
        *V411_SHADOW*)
          opts='[{"kind":"allow_once","optionId":"allow-once"},{"kind":"reject_once","optionId":"reject-once"}]'
          update() { emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":'"$1"'}}'; }
          usage() { update '{"sessionUpdate":"usage_update","used":15,"usage":{"inputTokens":20,"cachedInputTokens":'"$1"',"outputTokens":'"$2"',"thoughtTokens":'"$3"'}}'; }
          finish() { update '{"sessionUpdate":"tool_call_update","toolCallId":"'"$1"'","status":"completed"}'; }
          for color in red blue; do
            emit '{"jsonrpc":"2.0","id":"p-'"$color"'","method":"session/request_permission","params":{"sessionId":"agy-d78-set","toolCall":{"kind":"edit","toolCallId":"'"$color"'","rawInput":{"Path":"'"$color"'.txt","Content":"ok","Overwrite":true},"locations":[{"path":"'"$color"'.txt"}],"content":[{"type":"diff","newText":"ok"}]},"options":'"$opts"'}}'
            decision=$(ans)
            case "$line" in *EXPIRE*)
              test "$decision" = deny || exit 95
              printf declined > "$HOME/declined"
              update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"declined"}}'
              emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
              continue 2 ;;
            esac
            test "$decision" = allow || exit 92
            printf ok > "$color.txt"
            if [ "$color" = red ]; then
              usage 2 10 4
              case "$line" in *PARALLEL*) continue ;; esac
            else
              usage 18 2 1
              case "$line" in *PARALLEL*) finish red ;; esac
            fi
            finish "$color"
          done
          emit '{"jsonrpc":"2.0","id":"p-build","method":"session/request_permission","params":{"sessionId":"agy-d78-set","toolCall":{"kind":"execute","toolCallId":"build","rawInput":{"CommandLine":"make test","Cwd":"'"$PWD"'"}},"options":'"$opts"'}}'
          test "$(ans)" = allow || exit 93
          /usr/bin/make -s test >/dev/null || exit 96
          finish build
          usage 3 8 2
          usage 2 16 7
          case "$line" in *HOST_STREAM*) sleep 2; exit 94 ;; esac
          update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"review finished"}}'
          case "$line" in *FAIL*) exit 1 ;; esac
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
          continue ;;
        *V411_USAGE*)
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"streaming now!"}}}}'
          sleep 0.04
          for update in 1 2; do
            emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"usage_update","used":7,"usage":{"inputTokens":5,"cachedInputTokens":3,"outputTokens":2}}}}'
          done
          n=0
          while [ ! -f "$HOME/release-usage" ] && [ "$n" -lt 200 ]; do n=$((n+1)); sleep 0.05; done
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
          continue ;;
        *V410_STREAM*)
          emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"streaming now!"}}}}'
          continue ;;
        *V410_REFUSE*)
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"refusal"}}'
          continue ;;
        *V410_READ*)
          n=0
          check_permission() {
            n=$((n+1))
            emit '{"jsonrpc":"2.0","id":"p'"$n"'","method":"session/request_permission","params":{"sessionId":"agy-d78-set","toolCall":{"kind":"'"$1"'","toolCallId":"c'"$n"'","rawInput":{"Path":"'"$2"'"}},"options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
            IFS= read -r response || exit 90
            case "$response" in *'"optionId":"'"$3"'"'*) ;; *) exit 91;; esac
          }
          check_permission read 练习簿.md allow
          check_permission read .hexagon/skills/傅里叶频谱校验/SKILL.md allow
          check_permission edit 练习簿.md reject
          check_permission read ../outside reject
          check_permission read .git/config reject
          emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"max_tokens"}}'
          continue ;;
      esac
      opts='[{"kind":"allow_once","optionId":"allow-once"},{"kind":"reject_once","optionId":"reject-once"}]'
      emit '{"jsonrpc":"2.0","id":"p-ok","method":"session/request_permission","params":{"sessionId":"agy-d78-set","toolCall":{"kind":"edit","toolCallId":"tc-ok","rawInput":{"Path":"agy_settled.txt","Content":"written-on-disk\n","Overwrite":true},"locations":[{"path":"agy_settled.txt"}],"content":[{"type":"diff","newText":"written-on-disk\n"}]},"options":'"$opts"'}}'
      if [ "$(ans)" = "allow" ]; then printf 'written-on-disk\n' > agy_settled.txt; fi
      emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-ok","status":"completed"}}}'
      emit '{"jsonrpc":"2.0","id":"p-fail","method":"session/request_permission","params":{"sessionId":"agy-d78-set","toolCall":{"kind":"edit","toolCallId":"tc-fail","rawInput":{"Path":"agy_failed.txt","Content":"nope\n","Overwrite":true},"locations":[{"path":"agy_failed.txt"}],"content":[{"type":"diff","newText":"nope\n"}]},"options":'"$opts"'}}'
      _=$(ans)
      emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-fail","status":"failed"}}}'
      emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d78-set","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"agy-done"}}}}'
      emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}'
      ;;
  esac
done
"##;

    // Codex mock: fc-ok completes after writing disk; fc-fail has status="failed".
    let codex_script = r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
emit() { printf '%s\n' "$1"; }
ans() {
  IFS= read -r resp || exit 90
  case "$resp" in
    *'"decision":"accept"'*) echo allow ;;
    *) echo deny ;;
  esac
}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"id":'"$rid"',"result":{"serverInfo":{"name":"codex","version":"0.177.4"}}}'
      ;;
    *'"method":"thread/start"'*|*'"method":"thread/resume"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      ade=$(printf '%s' "$line" | /usr/bin/python3 -IBc 'import json,sys;print(json.load(sys.stdin)["params"]["config"]["mcp_servers"]["ade"]["command"])')
      test -x "$ade" || exit 96
      sb='{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}'
      echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
      emit '{"id":'"$rid"',"result":{"approvalsReviewer":"user","approvalPolicy":"untrusted","sandbox":'"$sb"',"thread":{"id":"th-set"}}}'
      ;;
    *'"method":"turn/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"id":'"$rid"',"result":{"turn":{"id":"tu-set"}}}'
      if [ -f "$HOME/v410-write" ]; then
        read -r one two < "$HOME/v410-write" || exit 97
        change() { printf '{"path":"%s","kind":{"type":"add"},"diff":"+ok\\n"}' "$1"; }
        batch=$(change "$one")
        if [ -n "$two" ]; then batch="$batch,$(change "$two")"; fi
        emit '{"method":"item/started","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"batch","type":"fileChange","changes":['"$batch"']}}}'
        emit '{"id":103,"method":"item/fileChange/requestApproval","params":{"threadId":"th-set","turnId":"tu-set","itemId":"batch"}}'
        test "$(ans)" = allow || exit 98
        for file in "$one" "$two"; do
          if [ -n "$file" ]; then (set -C; printf 'ok\n' > "$file") || exit 99; fi
        done
        emit '{"method":"item/completed","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"batch","type":"fileChange","status":"completed"}}}'
        emit '{"method":"turn/completed","params":{"threadId":"th-set","turn":{"id":"tu-set","status":"completed"}}}'
        continue
      fi
      case "$line" in
        *V411_MULTI*)
          emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"我先核对项目说明。"}}'
          emit '{"method":"thread/tokenUsage/updated","params":{"threadId":"th-set","turnId":"tu-set","tokenUsage":{"last":{"inputTokens":12000,"cachedInputTokens":2000,"outputTokens":150,"reasoningOutputTokens":80},"total":{"inputTokens":12000,"cachedInputTokens":2000,"outputTokens":150,"reasoningOutputTokens":80}}}}'
          emit '{"method":"thread/tokenUsage/updated","params":{"threadId":"th-set","turnId":"tu-set","tokenUsage":{"last":{"inputTokens":13000,"cachedInputTokens":12000,"outputTokens":40,"reasoningOutputTokens":10},"total":{"inputTokens":25000,"cachedInputTokens":14000,"outputTokens":190,"reasoningOutputTokens":90}}}}'
          emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"核对完成。"}}'
          emit '{"method":"turn/completed","params":{"threadId":"th-set","turn":{"id":"tu-set","status":"completed"}}}'
          continue ;;
        *V411_USAGE*)
          emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"streaming now!"}}'
          sleep 0.04
          emit '{"method":"account/rateLimits/updated","params":{"rateLimits":{"primary":{"usedPercent":15,"windowMinutes":300,"resetsAt":1800000000}}}}'
          emit '{"method":"thread/tokenUsage/updated","params":{"threadId":"th-set","turnId":"tu-set","tokenUsage":{"last":{"inputTokens":5,"cachedInputTokens":3,"outputTokens":2},"total":{"outputTokens":22}}}}'
          n=0
          while [ ! -f "$HOME/release-usage" ] && [ "$n" -lt 200 ]; do n=$((n+1)); sleep 0.05; done
          emit '{"method":"turn/completed","params":{"threadId":"th-set","turn":{"id":"tu-set","status":"completed"}}}'
          continue ;;
        *V410_STREAM*)
          emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"streaming now!"}}'
          continue ;;
      esac
      emit '{"method":"item/started","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-ok","type":"fileChange","changes":[{"path":"codex_settled.txt","kind":{"type":"add"},"diff":"+codex\n"}]}}}'
      emit '{"id":101,"method":"item/fileChange/requestApproval","params":{"threadId":"th-set","turnId":"tu-set","itemId":"fc-ok"}}'
      test "$(ans)" = allow || exit 91
      (set -C; printf 'codex\n' > codex_settled.txt) || exit 92
      emit '{"method":"item/completed","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-ok","type":"fileChange","status":"completed"}}}'
      emit '{"method":"item/started","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-fail","type":"fileChange","changes":[{"path":"codex_failed.txt","kind":{"type":"update"},"diff":"-before\n+no\n"}]}}}'
      emit '{"id":102,"method":"item/fileChange/requestApproval","params":{"threadId":"th-set","turnId":"tu-set","itemId":"fc-fail"}}'
      test "$(ans)" = allow || exit 93
      # A missing preimage fails before a modification can commit.
      if grep -qx before codex_failed.txt 2>/dev/null; then exit 94; fi
      test ! -e codex_failed.txt || exit 95
      emit '{"method":"item/completed","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-fail","type":"fileChange","status":"failed"}}}'
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"codex-done"}}'
      emit '{"method":"turn/completed","params":{"threadId":"th-set","turn":{"id":"tu-set","status":"completed"}}}'
      ;;
  esac
done
"##;

    write_exec(&home.join(".local/bin/agy"), agy_script)?;
    write_exec(&home.join(".local/bin/codex"), codex_script)?;
    Ok((tmp, home, repo))
}

fn direct_session(c: &mut Client, repo: &Path, agent: Agent, model: &str) -> Test<SessionId> {
    let backend = wait_backend(c, agent)?;
    let scope = bind_workspace(c, repo)?;
    let bot = create_bot(
        c,
        "Restart",
        backend.backend_id,
        model,
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let sid = create_session(c, SessionTarget::DirectBot { bot_id: bot.bot_id }, scope)?;
    set_l1(c, &sid)?;
    Ok(sid)
}

#[test]
fn inv_v410_sec8_01_02_06_batch_grant_survives_turns_with_single_use_wire() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for batches in [
        ["暮.txt 朝.txt", "山茶.txt"],
        ["山茶.txt", "暮.txt 朝.txt"],
        ["暮.txt 朝.txt", "山茶.txt 海棠.txt"],
    ] {
        let (_tmp, home, repo) = direct_fixture()?;
        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let sid = direct_session(&mut c, &repo, Agent::Codex, "gpt-5.4")?;
        let db = Connection::open_with_flags(
            home.join(".hexagon/v2/db/main.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        for (index, batch) in batches.into_iter().enumerate() {
            fs::write(home.join("v410-write"), format!("{batch}\n"))?;
            let turn = send_msg(&mut c, &sid, "write", vec![])?
                .pop()
                .ok_or("turn")?;
            if index == 0 {
                let (aid, entry, _) = wait_approval(&mut c, &sid, &[])?;
                resolve_approval(
                    &mut c,
                    &sid,
                    &aid,
                    &entry,
                    ToolApprovalResolution::ApprovedSession,
                )?;
            }
            let snap = wait_snapshot_settled(&mut c, &sid)?;
            assert!(snap.active_turns.is_empty());
            let saved: (i64, i64) = db.query_row(
                "SELECT count(*),sum(reusable) FROM tool_approvals WHERE session=?",
                [sid.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(saved, (1, 1));
            for file in batch.split_whitespace() {
                assert_eq!(fs::read_to_string(repo.join(file))?, "ok\n");
            }
            if index == 1 {
                let topic = serde_json::to_string(&StreamTopic::SessionTimeline {
                    session_id: sid.clone(),
                })?;
                let reused: i64 = db.query_row(
                    "SELECT count(*) FROM wire_log WHERE topic=? AND body LIKE ? AND body LIKE '%native_write approved (session)%'",
                    rusqlite::params![topic, format!("%{}%", turn.as_str())], |r| r.get(0),
                )?;
                assert_eq!(reused, 1);
            }
        }
        drop(c);
        d.stop()?;
    }
    Ok(())
}

#[test]
fn inv_usage_08_native_exact_counts_and_terminal_zero() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (agent, model, prompt) in [
        (Agent::Claude, "sonnet", "V411_USAGE"),
        (Agent::Claude, "sonnet", "V411_INVALID_USAGE"),
        (Agent::Codex, "gpt-5.4", "V411_USAGE"),
        (Agent::Agy, "neon", "V411_USAGE"),
    ] {
        let (_tmp, home, repo) = direct_fixture()?;
        if agent == Agent::Claude {
            write_exec(
                &home.join(".local/bin/claude"),
                r##"#!/bin/sh
case "$1" in
 --version) echo '2.1.346 (Claude Code)'; exit 0;;
 auth) echo '{"loggedIn":true}'; exit 0;;
esac
IFS= read -r prompt || exit 91
echo '{"type":"system","subtype":"init","session_id":"claude-test"}'
case "$prompt" in
 *V411_INVALID_USAGE*)
   # Reasoning exceeds output until the next message_delta. The live lane must survive.
   echo '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":10,"output_tokens":1,"reasoning_output_tokens":2}}}}'
   ;;
 *) echo '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":10,"output_tokens":0}}}}' ;;
esac
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"streaming now!"}}}'
sleep 0.04
echo '{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":2}}}'
case "$prompt" in
 *V411_INVALID_USAGE*) echo '{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":1}}}' ;;
esac
          n=0
          while [ ! -f "$HOME/release-usage" ] && [ "$n" -lt 200 ]; do n=$((n+1)); sleep 0.05; done
echo '{"type":"result","session_id":"claude-test","subtype":"success","is_error":false,"result":"streaming now!","usage":{"input_tokens":5,"cache_read_input_tokens":10,"output_tokens":2}}'
read -r eof
exit 0
"##,
            )?;
        }
        // Cold script verification belongs to fixture setup, outside the bounded probe.
        let fixture = home.join(".local/bin").join(agent.binary());
        assert!(
            std::process::Command::new(fixture)
                .env_clear()
                .arg("--version")
                .output()?
                .status
                .success()
        );
        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let A::BackendsProbed { backends, .. } = command(
            &mut c,
            C::ProbeAllBackends {
                include_login_shell_path: false,
            },
        )?
        else {
            return Err("probe".into());
        };
        let observed = backends
            .iter()
            .find(|b| b.display_name == agent.binary())
            .ok_or("missing backend")?;
        assert_eq!(
            observed.orthogonal.auth,
            protocol::AuthState::Authenticated,
            "{agent:?} {:?}",
            observed.ui_status
        );
        let sid = direct_session(&mut c, &repo, agent, model)?;
        let mut stream = open_session_delta_stream(&d.sock, &sid)?;
        let turn = send_msg(&mut c, &sid, prompt, vec![])?
            .pop()
            .ok_or("turn")?;
        let totals = |c: &mut Client| -> Test<protocol::UsageKpiSummary> {
            let R::UsageReport { report } = query(
                c,
                Q::GetUsageReport {
                    window: protocol::UsageWindow::OneHour,
                    dimension: protocol::UsageAttributionDimension::BackendModel,
                },
            )?
            else {
                return Err("report".into());
            };
            Ok(report.kpi)
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let kpi = totals(&mut c)?;
            if kpi.total_output_tokens.get() == 2 && kpi.live_tok_per_sec > 0. {
                break;
            }
            if let Some(ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TurnFailed { failure: error, .. },
                    },
                ..
            }) = read_wire_frame(&mut stream)?
            {
                return Err(format!("{agent:?} failed {error:?}").into());
            }
            assert!(Instant::now() < deadline, "{agent:?} {kpi:?}");
            thread::sleep(Duration::from_millis(30));
        }
        fs::write(home.join("release-usage"), [])?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "{agent:?}");
            if let Some(ServerFrame::StreamEvent {
                payload: StreamPayload::SessionDelta { delta },
                ..
            }) = read_wire_frame(&mut stream)?
            {
                match delta {
                    StreamDeltaEvent::TurnCompleted {
                        turn_id,
                        output_tokens,
                        live_tok_per_sec,
                        ..
                    } => {
                        assert_eq!(turn_id, turn);
                        assert_eq!(output_tokens.get(), 2);
                        assert!(live_tok_per_sec > 0.);
                        break;
                    }
                    StreamDeltaEvent::TurnFailed { .. } => {
                        return Err(format!("{agent:?} failed").into());
                    }
                    _ => {}
                }
            }
        }
        let kpi = totals(&mut c)?;
        assert_eq!(kpi.total_output_tokens.get(), 2);
        assert_eq!(kpi.live_tok_per_sec, 0.);
        d.stop()?;
    }
    Ok(())
}

#[test]
fn inv_v410_sec2_01_shutdown_during_direct_stream_preserves_queue() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let restart = TimelineEntryKind::SystemNotice {
        code: None,
        severity: protocol::NoticeSeverity::Info,
        message: "Interrupted during daemon restart.".into(),
    };
    for (agent, model) in [(Agent::Agy, "neon"), (Agent::Codex, "gpt-5.4")] {
        let (_tmp, home, repo) = direct_fixture()?;
        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let sid = direct_session(&mut c, &repo, agent, model)?;
        let mut sub = open_session_delta_stream(&d.sock, &sid)?;
        let turn = send_msg(&mut c, &sid, "V410_STREAM", vec![])?
            .pop()
            .ok_or("turn")?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() >= deadline {
                return Err("missing active native stream".into());
            }
            if let Some(ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TextDelta { turn_id, delta, .. },
                    },
                ..
            }) = read_wire_frame(&mut sub)?
                && turn_id == turn
                && delta.contains("streaming")
            {
                break;
            }
        }
        let queue: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|text| protocol::PersistedQueuedMessage {
                id: fresh_id(),
                text: text.into(),
                mentions: vec![],
                created_at_ms: protocol::SafeU64::ZERO,
            })
            .collect();
        let saved = command(
            &mut c,
            C::SaveSessionDraft {
                session_id: sid.clone(),
                queued_messages: queue.clone(),
                text: String::new(),
                attachment_tokens: vec![],
                retained_attachment_ids: vec![],
                stashed_text: None,
                base_revision: Some(protocol::SafeU64::ZERO),
                window_id: Some(fresh_id()),
            },
        )?;
        assert!(matches!(saved, A::SessionDraftSaved { .. }));
        drop(sub);
        drop(c);
        d.stop()?; // Request::Shutdown and join before recovery can repair a missing notice.
        {
            let db = Connection::open_with_flags(
                home.join(".hexagon/v2/db/main.sqlite"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let body: String = db.query_row(
                "SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC LIMIT 1",
                [sid.as_str()],
                |row| row.get(0),
            )?;
            let entry: protocol::TimelineEntry = serde_json::from_str(&body)?;
            assert_eq!(entry.kind, restart);
        }
        let warm = Daemon::start(&home)?;
        let mut c = warm.client()?;
        let snap = wait_snapshot_settled(&mut c, &sid)?;
        assert!(snap.active_turns.is_empty() && !snap.summary.is_running);
        assert!(snap.entries.iter().any(|e| matches!(&e.kind,
            TimelineEntryKind::AssistantMessage { turn_id, text, .. }
                if *turn_id == turn && text.contains("streaming"))));
        assert_eq!(snap.entries.iter().filter(|e| e.kind == restart).count(), 1);
        assert!(!snap.entries.iter().any(|e| matches!(
            e.kind,
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::PolicyHardRefusal),
                ..
            }
        )));
        let sent = snap
            .entries
            .iter()
            .filter(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }));
        assert_eq!(sent.count(), 1);
        let R::SessionDraft { draft: Some(draft) } =
            query(&mut c, Q::GetSessionDraft { session_id: sid })?
        else {
            return Err("lost pending queue".into());
        };
        assert_eq!(draft.queued_messages, queue);
        drop(c);
        warm.stop()?;
    }
    Ok(())
}

#[test]
fn inv_v410_sec4_05_07_read_only_linked_tree_retains_denials() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = direct_fixture()?;
    let tree = home.join("圆绘新树410");
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
        vec!["worktree", "add", "--detach", "../圆绘新树410", "HEAD"],
    ] {
        assert!(
            std::process::Command::new("/usr/bin/git")
                .env_clear()
                .env("HOME", &home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(&repo)
                .args(args)
                .status()?
                .success()
        );
    }
    assert!(tree.join(".git").is_file());
    fs::write(tree.join("练习簿.md"), "original")?;
    let skill = tree.join(".hexagon/skills/傅里叶频谱校验");
    fs::create_dir_all(&skill)?;
    fs::write(skill.join("SKILL.md"), "Read only")?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let sid = direct_session(&mut c, &tree, Agent::Agy, "neon")?;
    command(
        &mut c,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ReadOnlyPlan,
            host_approval_receipt_id: None,
        },
    )?;
    let turn = send_msg(&mut c, &sid, "V410_READ", vec![])?
        .pop()
        .ok_or("turn")?;
    let snap = wait_snapshot_settled(&mut c, &sid)?;
    assert!(snap.entries.iter().any(|e| matches!(&e.kind,
        TimelineEntryKind::AssistantMessage { turn_id, text, tool_receipts, .. }
            if *turn_id == turn && text.is_empty() && tool_receipts.len() == 3
            && tool_receipts.iter().all(|r| r.tool_name == "native_permission_denied"
                && r.status == ToolExecutionStatus::Failed))));
    assert!(snap.entries.iter().any(|e| matches!(&e.kind,
        TimelineEntryKind::SystemNotice { code: Some(ErrorCode::ContextOverflow), message, .. }
            if message.ends_with(" [cause=acp_stop:max_tokens_empty]"))));
    assert_eq!(fs::read_to_string(tree.join("练习簿.md"))?, "original");
    drop(c);
    d.stop()
}

#[test]
fn inv_v410_sec2_05_direct_policy_refusals_are_not_interruptions() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for prompt in ["V410_REFUSE", "V410_SHIELD"] {
        let (_tmp, home, repo) = direct_fixture()?;
        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let sid = direct_session(&mut c, &repo, Agent::Agy, "neon")?;
        if prompt == "V410_SHIELD" {
            fs::write(repo.join(".hexignore"), "private/**\n")?;
        }
        assert_eq!(send_msg(&mut c, &sid, prompt, vec![])?.len(), 1);
        let snap = wait_snapshot_settled(&mut c, &sid)?;
        if prompt == "V410_REFUSE" {
            assert!(snap.entries.iter().any(|e| matches!(&e.kind,
                TimelineEntryKind::SystemNotice { message, .. }
                    if message.ends_with(" [cause=acp_stop:refusal]"))));
        }
        assert!(
            snap.entries.iter().any(|e| matches!(
                e.kind,
                TimelineEntryKind::SystemNotice {
                    code: Some(ErrorCode::PolicyHardRefusal),
                    ..
                }
            )),
            "{prompt}: {:?}",
            snap.entries
        );
        drop(c);
        d.stop()?;
    }
    Ok(())
}

/// INV-D78-09: Both Agy (`gemini.rs` `tool_call_update(completed)`) and Codex (`codex_app_server.rs`
/// `item/completed`) emit a second `StreamDeltaEvent::ToolEvent` after true disk completion with
/// the EXACT SAME `call_id`, `status == Committed`, `digest == Some("settled")`, 0 extra timeline
/// messages, and no duplicate tool cards; while `"failed"`/`"cancelled"` NEVER emit `"settled"`.
#[test]
fn d78_4_true_on_disk_settled_tool_event_for_agy_and_codex() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = direct_fixture()?;

    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let agy_b = wait_backend(&mut c, Agent::Agy)?;
    let codex_b = wait_backend(&mut c, Agent::Codex)?;
    let scope = bind_workspace(&mut c, &repo)?;

    for (name, backend_id, model, expected_file, expected_text) in [
        (
            "AgySettled",
            agy_b.backend_id,
            "neon",
            "agy_settled.txt",
            "agy-done",
        ),
        (
            "CodexSettled",
            codex_b.backend_id,
            "gpt-5.4",
            "codex_settled.txt",
            "codex-done",
        ),
    ] {
        let bot = create_bot(
            &mut c,
            name,
            backend_id,
            model,
            ToolPermissionProfile::StandardWorkspace,
        )?;
        let sid = create_session(
            &mut c,
            SessionTarget::DirectBot { bot_id: bot.bot_id },
            scope.clone(),
        )?;
        set_l1(&mut c, &sid)?;
        let mut sub = open_session_delta_stream(&d.sock, &sid)?;

        let turn_id = send_msg(&mut c, &sid, "WRITE_AND_SETTLE", vec![])?[0].clone();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let (aid, entry, _) = wait_approval(&mut c, &sid, &seen)?;
            seen.push(aid.clone());
            resolve_approval(
                &mut c,
                &sid,
                &aid,
                &entry,
                ToolApprovalResolution::ApprovedOnce,
            )?;
        }
        let snap = wait_snapshot_settled(&mut c, &sid)?;
        assert!(repo.join(expected_file).exists());

        // Collect all ToolEvent deltas emitted for this turn.
        let events = collect_tool_events(&mut sub, Duration::from_secs(2));
        let committed_initial: Vec<_> = events
            .iter()
            .filter(|r| r.status == ToolExecutionStatus::Committed && r.digest.is_none())
            .collect();
        let settled_events: Vec<_> = events
            .iter()
            .filter(|r| {
                r.status == ToolExecutionStatus::Committed
                    && r.digest.as_ref().map(|d| d.as_str()) == Some("settled")
            })
            .collect();

        assert_eq!(
            settled_events.len(),
            1,
            "{name}: exactly 1 completed write must emit digest=Some(\"settled\") (failed write must NOT), got events={events:?}"
        );
        let settled_call_id = &settled_events[0].call_id;
        assert!(
            committed_initial
                .iter()
                .any(|r| &r.call_id == settled_call_id),
            "{name}: settled ToolEvent must reuse exact same call_id as initial Committed ToolEvent"
        );
        assert!(
            settled_events[0]
                .affected_target
                .as_deref()
                .is_some_and(|t| t.contains(expected_file)),
            "{name}: settled ToolEvent must preserve affected_target for {expected_file}: {:?}",
            settled_events[0]
        );

        // Exactly ONE AssistantMessage in timeline (0 extra messages from on_direct_effect_settled!).
        let assistant_msgs: Vec<_> = snap
            .entries
            .iter()
            .filter(|e| {
                matches!(
                    &e.kind,
                    TimelineEntryKind::AssistantMessage { turn_id: tid, .. } if *tid == turn_id
                )
            })
            .collect();
        assert_eq!(
            assistant_msgs.len(),
            1,
            "{name}: on_direct_effect_settled must NOT append extra AssistantMessage rows: {assistant_msgs:?}"
        );
        if let TimelineEntryKind::AssistantMessage { text, .. } = &assistant_msgs[0].kind {
            assert!(text.contains(expected_text));
        }
    }

    d.stop()
}

#[test]
fn inv_v411_sec1_01_multistep_exact_usage_survives_cache_jump() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = direct_fixture()?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let sid = direct_session(&mut c, &repo, Agent::Codex, "gpt-5.4")?;
    let mut stream = open_session_delta_stream(&d.sock, &sid)?;
    let turn = send_msg(&mut c, &sid, "V411_MULTI", vec![])?[0].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline);
        if let Some(ServerFrame::StreamEvent {
            payload: StreamPayload::SessionDelta { delta },
            ..
        }) = read_wire_frame(&mut stream)?
        {
            match delta {
                StreamDeltaEvent::TurnCompleted {
                    turn_id,
                    output_tokens,
                    ..
                } => {
                    assert_eq!(turn_id, turn);
                    assert_eq!(output_tokens.get(), 190);
                    break;
                }
                StreamDeltaEvent::TurnFailed { failure, .. } => {
                    return Err(format!("{failure:?}").into());
                }
                _ => {}
            }
        }
    }
    let R::UsageReport { report } = query(
        &mut c,
        Q::GetUsageReport {
            window: protocol::UsageWindow::OneHour,
            dimension: protocol::UsageAttributionDimension::BackendModel,
        },
    )?
    else {
        return Err("usage".into());
    };
    let k = report.kpi;
    assert_eq!(
        (
            k.total_input_tokens.get(),
            k.total_cache_read_tokens.get(),
            k.total_output_tokens.get()
        ),
        (25000, 14000, 190)
    );
    d.stop()
}

#[test]
fn inv_v411_sec2_01_05_06_07_08_approval_windows_and_parallel_effects() -> Test {
    use std::os::unix::fs::MetadataExt;
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for variant in [
        "EMPTY",
        "EDIT",
        "PARALLEL",
        "FAIL",
        "HOST_STREAM",
        "CANCEL",
        "STALE_PRE",
    ] {
        let (_tmp, home, repo) = direct_fixture()?;
        let makefile = "test:\n\tmkdir -p reports && printf artifact > reports/artifact.log\n";
        fs::write(repo.join("Makefile"), makefile)?;
        let d = Daemon::start(&home)?;
        let mut c = d.client()?;
        let sid = direct_session(&mut c, &repo, Agent::Agy, "neon")?;
        let initial = wait_snapshot_settled(&mut c, &sid)?;
        let sc = initial.summary.workspace.scope_id().ok_or("scope")?.clone();
        let mut sub = open_session_delta_stream(&d.sock, &sid)?;
        let (before_pre, before_post, _) = hex_daemon::transport::shadow_checkpoint_counters();
        let text = format!("V411_SHADOW {variant}");
        let turn = send_msg(&mut c, &sid, &text, vec![])?[0].clone();
        let pause = repo.join("pause.txt");
        let mut seen = vec![];
        let mut inode = 0;
        let mut post = 0;
        for i in 0..3 {
            let (id, entry, _) = wait_approval(&mut c, &sid, &seen)?;
            seen.push(id.clone());
            if i == 0 {
                command(
                    &mut c,
                    C::CreateWorkspaceEntry {
                        session_id: sid.clone(),
                        scope_id: sc.clone(),
                        rel_path: "pause.txt".into(),
                        kind: protocol::WorkspaceEntryKind::File,
                    },
                )?;
                if variant != "EMPTY" {
                    command(
                        &mut c,
                        C::WriteWorkspaceFile {
                            session_id: sid.clone(),
                            scope_id: sc.clone(),
                            rel_path: "pause.txt".into(),
                            content_utf8: "manual".into(),
                            expected_sha256: Some(hex_core::sha256(b"").to_hex().into()),
                        },
                    )?;
                }
                inode = pause.metadata()?.ino();
            }
            if i == 0 && variant == "STALE_PRE" {
                let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
                assert_eq!(
                    db.execute(
                        "UPDATE wire_records SET body=json_set(body,'$.pre_checkpoint_ref','stale')
                     WHERE kind='TurnShadowInterrupted' AND id=?",
                        [turn.as_str()],
                    )?,
                    1
                );
                resolve_approval(
                    &mut c,
                    &sid,
                    &id,
                    &entry,
                    ToolApprovalResolution::ApprovedOnce,
                )?;
                break;
            }
            if i == 1 {
                if variant == "PARALLEL" {
                    assert!(matches!(c.ping(cmd_frame(C::CreateWorkspaceEntry {
                        session_id: sid.clone(), scope_id: sc.clone(), rel_path: "busy.txt".into(),
                        kind: protocol::WorkspaceEntryKind::File,
                    }))?, ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict));
                } else {
                    fs::write(repo.join("external.txt"), "outside")?;
                }
                if variant == "CANCEL" {
                    post = hex_daemon::transport::shadow_checkpoint_counters().1;
                    command(
                        &mut c,
                        C::CancelTurn {
                            session_id: sid.clone(),
                            turn_id: turn.clone(),
                        },
                    )?;
                    break;
                }
            }
            if i == 2 && variant == "HOST_STREAM" {
                // Only the disposable daemon's final save_usage will fail to decode its reservation.
                let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
                assert_eq!(
                    db.execute(
                        "UPDATE live_grants SET origin='{}' WHERE turn=? AND phase='dispatched'",
                        [turn.as_str()],
                    )?,
                    1
                );
            }
            resolve_approval(
                &mut c,
                &sid,
                &id,
                &entry,
                ToolApprovalResolution::ApprovedOnce,
            )?;
        }
        let snap = wait_snapshot_settled(&mut c, &sid)?;
        if variant == "EMPTY" {
            let (pre, post, _) = hex_daemon::transport::shadow_checkpoint_counters();
            assert_eq!((pre - before_pre, post - before_post), (1, 1));
        }
        if variant == "STALE_PRE" {
            assert!(!repo.join("red.txt").exists());
            assert_eq!(pause.metadata()?.ino(), inode);
            assert_eq!(fs::read(&pause)?, b"manual");
            d.stop()?;
            continue;
        }
        let mut receipts = vec![];
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if variant == "CANCEL" {
                receipts = collect_tool_events(&mut sub, Duration::from_millis(500));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "missing terminal event for {variant}"
            );
            let Some(ServerFrame::StreamEvent {
                payload: StreamPayload::SessionDelta { delta },
                ..
            }) = read_wire_frame(&mut sub)?
            else {
                continue;
            };
            match delta {
                StreamDeltaEvent::ToolEvent { receipt, .. } => receipts.push(receipt),
                StreamDeltaEvent::TurnCompleted { output_tokens, .. } => {
                    assert!(!matches!(variant, "FAIL" | "HOST_STREAM"));
                    assert_eq!(output_tokens.get(), 23);
                    break;
                }
                StreamDeltaEvent::TurnFailed { error, .. } => {
                    assert!(matches!(variant, "FAIL" | "HOST_STREAM"), "{error:?}");
                    if variant == "HOST_STREAM" {
                        assert!(
                            error
                                .details
                                .as_deref()
                                .is_some_and(|d| d.contains("[cause=acp_host_stream]"))
                        );
                        assert!(error.message.contains("reports/artifact.log"));
                    }
                    break;
                }
                _ => {}
            }
        }
        for row in &snap.entries {
            if let TimelineEntryKind::AssistantMessage { tool_receipts, .. } = &row.kind {
                receipts.extend(tool_receipts.iter().cloned());
            }
        }
        for receipt in &receipts {
            if receipt.call_id.starts_with("shadow-diff-") {
                let card = serde_json::to_string(receipt)?;
                assert!(!card.contains("pause.txt") && !card.contains("external.txt"));
            }
        }
        for row in &snap.entries {
            if let TimelineEntryKind::SystemNotice { message, .. } = &row.kind {
                assert!(!message.contains("pause.txt") && !message.contains("external.txt"));
            }
        }
        if variant == "CANCEL" {
            assert!(
                !receipts
                    .iter()
                    .any(|r| r.tool_name == "native_permission_denied")
            );
            assert_eq!(hex_daemon::transport::shadow_checkpoint_counters().1, post);
            let shadow = hex_daemon::scm::ShadowCheckpointStore::open_existing(
                &home.join(".hexagon/v2"),
                &repo,
            )?
            .ok_or("missing sealed segment")?;
            let diff = shadow.diff_turn(turn.as_str())?;
            assert_eq!(
                diff.iter()
                    .map(|f| f.entry.relative_path.as_str())
                    .collect::<Vec<_>>(),
                ["red.txt"]
            );
            assert_eq!(shadow.revert_turn_checkpoint(turn.as_str())?, ["red.txt"]);
        } else {
            let R::TurnDiff { diff } = query(
                &mut c,
                Q::GetTurnDiff {
                    session_id: sid.clone(),
                    turn_id: Some(turn.clone()),
                },
            )?
            else {
                return Err("turn diff".into());
            };
            let paths: Vec<_> = diff
                .files
                .iter()
                .map(|f| f.relative_path.as_str())
                .collect();
            assert_eq!(paths, ["blue.txt", "red.txt", "reports/artifact.log"]);
            if matches!(variant, "FAIL" | "HOST_STREAM") {
                assert!(snap.entries.iter().any(|e| matches!(&e.kind,
                    TimelineEntryKind::SystemNotice { message, .. } if message.contains("reports/artifact.log")
                    && (variant != "HOST_STREAM" || message.contains("[cause=acp_host_stream]")))));
                assert!(
                    receipts
                        .iter()
                        .any(|r| r.call_id.starts_with("shadow-diff-")
                            && r.summary.contains("reports/artifact.log"))
                );
            } else {
                assert!(snap.entries.iter().any(|e| matches!(&e.kind,
                    TimelineEntryKind::AssistantMessage { text, .. } if text.contains("review finished"))));
            }
            command(
                &mut c,
                C::RevertTurnCheckpoint {
                    session_id: sid,
                    turn_id: turn,
                },
            )?;
            assert!(!repo.join("red.txt").exists() && !repo.join("blue.txt").exists());
            assert!(!repo.join("reports/artifact.log").exists());
            assert_eq!(fs::read_to_string(repo.join("Makefile"))?, makefile);
        }
        assert_eq!(pause.metadata()?.ino(), inode);
        assert_eq!(
            fs::read_to_string(pause)?,
            if variant == "EMPTY" { "" } else { "manual" }
        );
        if variant != "PARALLEL" {
            assert_eq!(fs::read(repo.join("external.txt"))?, b"outside");
        }
        d.stop()?;
    }
    Ok(())
}

#[test]
fn inv_v411_sec5_01_to_05_expire_closes_one_approval_and_declines() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for stale_resolve in [false, true] {
        expired_approval(stale_resolve)?;
    }
    Ok(())
}

fn expired_approval(stale_resolve: bool) -> Test {
    let (_tmp, home, repo) = direct_fixture()?;
    let d = Daemon::start(&home)?;
    let mut c = d.client()?;
    let sid = direct_session(&mut c, &repo, Agent::Agy, "neon")?;
    let mut sub = open_session_delta_stream(&d.sock, &sid)?;
    let _ = send_msg(&mut c, &sid, "V411_SHADOW EXPIRE", vec![])?;
    let (id, ticket, _) = wait_approval(&mut c, &sid, &[])?;
    command(
        &mut c,
        C::UpdateLookAroundConfig {
            bot_id: ticket.bot_id.ok_or("bot")?,
            config: protocol::LookAroundConfig {
                focus_prompt: "updated".into(),
                ..Default::default()
            },
        },
    )?;
    let start = Instant::now();
    if stale_resolve {
        assert!(matches!(
            c.ping(cmd_frame(C::ResolveToolApproval {
                session_id: sid.clone(),
                approval_id: id.clone(),
                resolution: ToolApprovalResolution::Rejected,
                note: None,
                host_approval_receipt_id: None,
            }))?,
            ServerFrame::Error { .. }
        ));
    }
    while !home.join("declined").exists() {
        assert!(start.elapsed() < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(5));
    }
    for resolution in [
        ToolApprovalResolution::ApprovedOnce,
        ToolApprovalResolution::ApprovedSession,
    ] {
        assert!(matches!(
            c.ping(cmd_frame(C::ResolveToolApproval {
                session_id: sid.clone(),
                approval_id: id.clone(),
                resolution,
                note: None,
                host_approval_receipt_id: None,
            }))?,
            ServerFrame::Error { .. }
        ));
    }
    wait_snapshot_settled(&mut c, &sid)?;
    let events = collect_tool_events(&mut sub, Duration::from_secs(1));
    let related: Vec<_> = events
        .iter()
        .filter(|r| {
            matches!(&r.payload,
        Some(protocol::ToolReceiptPayload::Approval { approval_id, .. }) if approval_id == &id)
        })
        .collect();
    assert_eq!(related.len(), 2);
    assert_eq!(related[0].status, ToolExecutionStatus::Running);
    assert_eq!(related[0].call_id, related[1].call_id);
    assert_eq!(related[1].status, ToolExecutionStatus::Failed);
    assert!(matches!(
        &related[1].payload,
        Some(protocol::ToolReceiptPayload::Approval {
            resolution: Some(ToolApprovalResolution::Rejected),
            ..
        })
    ));
    assert!(
        !events
            .iter()
            .any(|r| r.tool_name == "native_permission_denied")
    );
    assert!(!repo.join("red.txt").exists());
    d.stop()
}
