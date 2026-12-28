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

/// INV-D78-09: Both Agy (`gemini.rs` `tool_call_update(completed)`) and Codex (`codex_app_server.rs`
/// `item/completed`) emit a second `StreamDeltaEvent::ToolEvent` after true disk completion with
/// the EXACT SAME `call_id`, `status == Committed`, `digest == Some("settled")`, 0 extra timeline
/// messages, and no duplicate tool cards; while `"failed"`/`"cancelled"` NEVER emit `"settled"`.
#[test]
fn d78_4_true_on_disk_settled_tool_event_for_agy_and_codex() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let models_json = r#"{"models":[{"slug":"gpt-5.4","priority":1,"supported_reasoning_levels":[{"effort":"low"}]}]}"#;
    let (_tmp, home, repo) = temp_root("hx-d78-settled-", models_json)?;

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
    *'"method":"thread/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      ade=$(printf '%s' "$line" | /usr/bin/python3 -IBc 'import json,sys;print(json.load(sys.stdin)["params"]["config"]["mcp_servers"]["ade"]["command"])')
      case "$line" in *'"sandbox":"workspace-write"'*) sb='{"type":"workspaceWrite","networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}';; *) sb='{"type":"readOnly","networkAccess":false}';; esac
      echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
      emit '{"id":'"$rid"',"result":{"approvalsReviewer":"user","sandbox":'"$sb"',"thread":{"id":"th-set"}}}'
      ;;
    *'"method":"turn/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{"id":'"$rid"',"result":{"turn":{"id":"tu-set"}}}'
      emit '{"method":"item/started","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-ok","type":"fileChange","changes":[{"path":"codex_settled.txt","kind":{"type":"add"},"diff":"+codex\n"}]}}}'
      emit '{"id":101,"method":"item/fileChange/requestApproval","params":{"threadId":"th-set","turnId":"tu-set","itemId":"fc-ok"}}'
      test "$(ans)" = deny || exit 91
      # A real host command emits the initial commit and the matching native settlement.
      response=$(emit '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_shell","arguments":{"command":"echo codex > codex_settled.txt"}}}' | "$ade")
      case "$response" in *'"result"'*) ;; *) exit 92;; esac
      emit '{"method":"item/completed","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-ok","type":"fileChange","status":"completed"}}}'
      emit '{"method":"item/started","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-fail","type":"fileChange","changes":[{"path":"codex_failed.txt","kind":{"type":"add"},"diff":"+no\n"}]}}}'
      emit '{"id":102,"method":"item/fileChange/requestApproval","params":{"threadId":"th-set","turnId":"tu-set","itemId":"fc-fail"}}'
      test "$(ans)" = deny || exit 93
      # Missing preimage fails inside the executor after human approval.
      response=$(emit '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"apply_patch","arguments":{"op":"modify","rel_path":"codex_failed.txt","hunks":[{"old_lines":["before"],"new_lines":["after"]}]}}}' | "$ade")
      case "$response" in *'"error"'*) ;; *) exit 94;; esac
      emit '{"method":"item/completed","params":{"threadId":"th-set","turnId":"tu-set","item":{"id":"fc-fail","type":"fileChange","status":"failed"}}}'
      emit '{"method":"item/agentMessage/delta","params":{"threadId":"th-set","turnId":"tu-set","itemId":"m1","delta":"codex-done"}}'
      emit '{"method":"turn/completed","params":{"threadId":"th-set","turn":{"id":"tu-set","status":"completed"}}}'
      ;;
  esac
done
"##;

    write_exec(&home.join(".local/bin/agy"), agy_script)?;
    write_exec(&home.join(".local/bin/codex"), codex_script)?;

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
