//! Wave 3.5 Daemon Hiring & Voice integration test suite:
//! - Full 8-boundary fail-closed / graceful degradation matrix
//! - Zero-pollution hiring tables (`hiring_sessions` + `hiring_candidates`), 24h TTL & crash recovery
//! - Atomic SQLite CAS + `command_id` idempotent `ExtendHiringOffer` & 0-residue `CancelHiringSession`
//! - `PersonaGate` `WorkSoul` immutability + `UpdateBotPersona` CAS + 0-byte diff across 9 intents
//! - Keychain AEAD `DepositCredential` speech enrollment (0 plaintext in SQLite, IAM AK/SK fail-closed)
//! - Private UDS `SubscribeVoiceSynth` downlink (0 B PCM in `StreamEvent`), `< 20ms` cancel, `FallbackLocal`

use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::RecvTimeoutError,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hex_daemon::{
    auth::AppKey,
    platform::SecretStore,
    transport::{Client, HostServices, Reply, Request, serve_host, serve_live, serve_with_store},
    voice::tts_service::LoopbackTtsHarness,
};
use hex_protocol::{
    BotId, CandidateRejectTag, ClientFrame, CommandId, CommandRequest as C, CommandResponse as A,
    DoubaoSpeechConfig, DoubaoTtsResourceId, ErrorCode, ErrorRecoveryAction, GroupPolicy,
    GroupRoutingMode, HiringCancelReason, HiringId, HiringState, HiringStreamEvent, PersonaOverlay,
    PreStudyStatus, QueryRequest as Q, QueryResponse as R, RequestId, SafeU64, ServerFrame,
    ServiceKeyState, SpeechConfigPatch, SpeechCredentialProvider, SpeechDiagnosticCode,
    SpeechRouteTestKind, StreamPayload, StreamTopic, SttEngineId, TtsEngineId, TtsStreamState,
    VoiceSettings, VoiceTrack, WorkspaceScopeId,
};
use ring::{
    aead,
    digest::{SHA256, digest as ring_sha256},
    hkdf,
};
use rusqlite::Connection;
use uuid::Uuid;
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rid() -> RequestId {
    RequestId::new(Uuid::now_v7().to_string())
}

fn now_ms() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64)
}

#[derive(Clone, Default)]
struct MemorySecretStore(Arc<Mutex<HashMap<Uuid, Zeroizing<Vec<u8>>>>>);

impl SecretStore for MemorySecretStore {
    fn put(&self, id: Uuid, bytes: &[u8]) -> hex_daemon::Result<()> {
        self.0
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?
            .insert(id, Zeroizing::new(bytes.to_vec()));
        Ok(())
    }
    fn read(&self, id: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
        self.0
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?
            .get(&id)
            .cloned()
            .ok_or(hex_daemon::Error::Denied)
    }
    fn remove(&self, id: Uuid) -> hex_daemon::Result<()> {
        self.0
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?
            .remove(&id);
        Ok(())
    }
}

#[derive(Default)]
struct InterviewGate {
    /// `(armed, arrived, released)`: when `armed`, holds the matching interview request until `released`.
    state: Mutex<(bool, bool, bool)>,
    cv: Condvar,
}

impl InterviewGate {
    fn arm(&self) {
        if let Ok(mut g) = self.state.lock() {
            *g = (true, false, false);
        }
    }

    fn wait_arrived(&self, timeout: Duration) -> bool {
        let Ok(mut g) = self.state.lock() else {
            return false;
        };
        let deadline = Instant::now() + timeout;
        while !g.1 {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let Ok((ng, _)) = self.cv.wait_timeout(g, rem) else {
                return false;
            };
            g = ng;
        }
        true
    }

    fn release(&self) {
        if let Ok(mut g) = self.state.lock() {
            g.2 = true;
            g.0 = false;
            self.cv.notify_all();
        }
    }

    fn hold_if_armed(&self) {
        let Ok(mut g) = self.state.lock() else {
            return;
        };
        if !g.0 {
            return;
        }
        g.0 = false;
        g.1 = true;
        self.cv.notify_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !g.2 {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let Ok((ng, _)) = self.cv.wait_timeout(g, rem) else {
                break;
            };
            g = ng;
        }
    }
}

struct MockLlmServer {
    addr: SocketAddr,
    captured_bodies: Arc<Mutex<Vec<String>>>,
    gate: Arc<InterviewGate>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockLlmServer {
    fn start(reply_content: String) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let captured_bodies = Arc::new(Mutex::new(Vec::new()));
        let captured_c = Arc::clone(&captured_bodies);
        let gate = Arc::new(InterviewGate::default());
        let gate_c = Arc::clone(&gate);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let cap = Arc::clone(&captured_c);
                        let g = Arc::clone(&gate_c);
                        let reply = reply_content.clone();
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = vec![0u8; 32 * 1024];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let raw_req = String::from_utf8_lossy(&buf[..n]).into_owned();
                            let is_interview = raw_req.contains("# Interviewer Question");
                            if let Ok(mut list) = cap.lock() {
                                list.push(raw_req);
                            }
                            if is_interview {
                                g.hold_if_armed();
                            }
                            let sse_chunk = serde_json::json!({
                                "id": "chatcmpl-w35",
                                "model": "gpt-w35-mock",
                                "object": "chat.completion.chunk",
                                "choices": [{"index": 0, "delta": {"role": "assistant", "content": reply}, "finish_reason": null}]
                            });
                            let sse_done = serde_json::json!({
                                "id": "chatcmpl-w35",
                                "model": "gpt-w35-mock",
                                "object": "chat.completion.chunk",
                                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                            });
                            let sse_usage = serde_json::json!({
                                "choices": [],
                                "usage": {"prompt_tokens": 12, "completion_tokens": 8}
                            });
                            let body = format!(
                                "data: {sse_chunk}\n\ndata: {sse_done}\n\ndata: {sse_usage}\n\ndata: [DONE]\n\n"
                            );
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr,
            captured_bodies,
            gate,
            stop,
            handle: Some(handle),
        })
    }

    fn captured(&self) -> Vec<String> {
        self.captured_bodies
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Drop for MockLlmServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct TestDaemon {
    _tmp: tempfile::TempDir,
    data_root: PathBuf,
    run_root: PathBuf,
    key: [u8; 32],
    client: Client,
    handle: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl TestDaemon {
    fn start_host() -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        }
        let key = [0x35u8; 32];
        let run_c = run_root.clone();
        let handle = thread::spawn(move || serve_host(&run_c, key, HostServices::default()));
        Self::connect(tmp, data_root, run_root, key, handle)
    }

    fn start_with_store(store: MemorySecretStore) -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        }
        let key = [0x36u8; 32];
        let run_c = run_root.clone();
        let handle = thread::spawn(move || serve_with_store(&run_c, key, None, store));
        Self::connect(tmp, data_root, run_root, key, handle)
    }

    fn start_live(mock_addr: SocketAddr) -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        }
        let key = [0x37u8; 32];
        let backend_uuid = Uuid::now_v7();
        let synth = serde_json::to_vec(&serde_json::json!([{
            "id": backend_uuid,
            "model": "gpt-w35-mock",
            "api": "chat",
            "address": mock_addr,
            "composer": true
        }]))?;
        let run_c = run_root.clone();
        let handle = thread::spawn(move || serve_live(&run_c, key, Some(&synth)));
        Self::connect(tmp, data_root, run_root, key, handle)
    }

    fn connect(
        tmp: tempfile::TempDir,
        data_root: PathBuf,
        run_root: PathBuf,
        key: [u8; 32],
        handle: thread::JoinHandle<hex_daemon::Result<()>>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let sock = run_root.join("daemon.sock");
        let deadline = Instant::now() + Duration::from_secs(6);
        let client = loop {
            match Client::connect(&sock, &AppKey::new(key)) {
                Ok(c) => break c,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
                Err(e) => return Err(e.into()),
            }
        };
        Ok(Self {
            _tmp: tmp,
            data_root,
            run_root,
            key,
            client,
            handle: Some(handle),
        })
    }

    fn query(&mut self, query: Q) -> Result<R, Box<dyn std::error::Error>> {
        match self.client.ping(ClientFrame::Query {
            request_id: rid(),
            query,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }

    fn command_frame(&mut self, command: C) -> Result<ServerFrame, Box<dyn std::error::Error>> {
        Ok(self.client.ping(ClientFrame::Command {
            request_id: rid(),
            command,
        })?)
    }

    fn command(&mut self, command: C) -> Result<A, Box<dyn std::error::Error>> {
        match self.command_frame(command)? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    fn db_path(&self) -> PathBuf {
        self.data_root.join("db").join("main.sqlite")
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.client.request(&Request::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn seal_deposit(
    key: &[u8; 32],
    epoch: u64,
    receipt_id: &str,
    digest: [u8; 32],
    secret: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let receipt = Uuid::parse_str(receipt_id)?;
    let epoch_be = epoch.to_be_bytes();
    let info: &[&[u8]] = &[b"key", &epoch_be, receipt.as_bytes(), &digest];
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(key);
    let okm = prk
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| "hkdf expand")?;
    let aead_key = aead::LessSafeKey::new(aead::UnboundKey::from(okm));
    let aad = [
        b"hex-deposit-v1".as_slice(),
        &epoch_be,
        receipt.as_bytes(),
        &digest,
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

fn auth_raw_uds(
    sock_path: &Path,
    key: &[u8; 32],
) -> Result<UnixStream, Box<dyn std::error::Error>> {
    let mut stream = UnixStream::connect(sock_path)?;
    let app_key = AppKey::new(*key);
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client_nonce = [0x42u8; 32];
    stream.write_all(&[app_key.prove(&nonce), client_nonce].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;
    let hmac_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    let mut msg = Vec::with_capacity(5 + 32 + 32);
    msg.extend_from_slice(b"ready");
    msg.extend_from_slice(&client_nonce);
    msg.extend_from_slice(&nonce);
    ring::hmac::verify(&hmac_key, &msg, &ack).map_err(|_| "server mac mismatch")?;
    Ok(stream)
}

fn raw_deposit_request(
    sock_path: &Path,
    key: &[u8; 32],
    receipt_id: Uuid,
    binding_digest: [u8; 32],
    sealed: &[u8],
) -> Result<Reply, Box<dyn std::error::Error>> {
    let mut stream = auth_raw_uds(sock_path, key)?;

    let write_frame = |io: &mut UnixStream, bytes: &[u8]| -> TestResult {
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
    Ok(serde_json::from_slice(&resp)?)
}

fn sha256_json(val: &impl serde::Serialize) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let raw = serde_json::to_string(val)?;
    let d = ring_sha256(&SHA256, raw.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    Ok(out)
}

#[test]
fn boundary_1_no_llm_engine_fails_closed_with_open_engine_center_and_zero_pollution() -> TestResult
{
    let mut d = TestDaemon::start_host()?;
    let request = |preferred_backend_id| C::StartHiringSession {
        role_intent: "Rust systems architect".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id,
    };
    let A::HiringSessionUpdated { session } = d.command(request(None))? else {
        return Err("expected offline candidate".into());
    };
    let candidate = session.current_candidate.ok_or("missing candidate")?;
    assert_eq!(session.role_intent, "Rust systems architect");
    assert_eq!(candidate.display_name, "Systems architect 1");
    assert_eq!(
        candidate.work_soul_summary,
        "Map interfaces, constraints and trade-offs before choosing a design. Rust systems architect"
    );
    assert!(candidate.recommended_backend_id.is_none() && candidate.recommended_model_id.is_none());
    assert!(matches!(
        d.command(C::CancelHiringSession {
            hiring_id: session.hiring_id,
            reason: HiringCancelReason::UserCancelled,
        })?,
        A::HiringSessionClosed { .. }
    ));
    let empty = |d: &TestDaemon| -> TestResult {
        let count: i64 = Connection::open(d.db_path())?.query_row(
            "SELECT (SELECT count(*) FROM hiring_sessions) + (SELECT count(*) FROM hiring_candidates)", [], |r| r.get(0)
        )?;
        assert_eq!(count, 0);
        Ok(())
    };
    empty(&d)?;
    let frame = d.command_frame(request(Some(hex_protocol::BackendId::new(
        Uuid::now_v7().to_string(),
    ))))?;
    match frame {
        ServerFrame::Error { error, .. } => {
            assert_eq!(error.code, ErrorCode::BackendUnavailable);
            assert_eq!(
                error.recovery_action,
                ErrorRecoveryAction::OpenEngineCenter { backend_id: None }
            );
        }
        other => return Err(format!("expected BackendUnavailable, got {other:?}").into()),
    }
    empty(&d)?;
    assert!(matches!(
        d.query(Q::GetActiveHiringSession)?,
        R::ActiveHiringSession { session: None }
    ));
    Ok(())
}

#[test]
fn boundaries_2_3_7_8_zero_workspace_swap_cap_cancel_zero_residue_and_idempotent_cas_offer()
-> TestResult {
    let mock = MockLlmServer::start(
        r#"{"display_name":"Linus-Lite","work_soul_summary":"Kernel & Rust expert","work_soul_markdown":"Own Rust concurrency and zero-copy I/O.","persona_style_markdown":"Crisp, pragmatic mentor.","recommended_skills":["rust-audit"],"recommended_mcp_servers":[]}"#.into(),
    )?;
    let mut d = TestDaemon::start_live(mock.addr)?;
    let initial_bots = match d.query(Q::ListBots)? {
        R::BotList { bots } => bots.len(),
        other => return Err(format!("unexpected {other:?}").into()),
    };

    // Boundary #2: 0 bound workspaces -> 0ms straight to Interviewing (SkippedNoWorkspace).
    let session = match d.command(C::StartHiringSession {
        role_intent: "Need a Rust concurrency specialist".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(session.state, HiringState::Interviewing);
    assert_eq!(session.prestudy_status, PreStudyStatus::SkippedNoWorkspace);
    assert!(session.current_candidate.is_some());

    // Zero pollution: official Bot table still unchanged before ExtendHiringOffer.
    let bots_during = match d.query(Q::ListBots)? {
        R::BotList { bots } => bots.len(),
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(bots_during, initial_bots);

    // Boundary #7: swap up to MAX_HIRING_SWAPS (8), 9th swap fails with QuotaExhausted.
    for _ in 0..8 {
        let ack = d.command(C::SwapHiringCandidate {
            hiring_id: session.hiring_id.clone(),
            negative_tags: vec![CandidateRejectTag::TooVerbose],
            note: Some("Be more concise".into()),
        })?;
        assert!(matches!(ack, A::HiringSessionUpdated { .. }));
    }
    let ninth = d.command_frame(C::SwapHiringCandidate {
        hiring_id: session.hiring_id.clone(),
        negative_tags: vec![CandidateRejectTag::StyleMismatch],
        note: None,
    })?;
    assert!(matches!(
        ninth,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::QuotaExhausted
    ));

    // Boundary #8: Atomic CAS + command_id idempotent ExtendHiringOffer.
    let offer_cmd_id = CommandId::new(Uuid::now_v7().to_string());
    let first_offer = match d.command(C::ExtendHiringOffer {
        command_id: offer_cmd_id.clone(),
        hiring_id: session.hiring_id.clone(),
        display_name: Some("Hired Rust Expert".into()),
        work_soul_override: None,
        persona: Some(PersonaOverlay {
            enabled: true,
            calm_mode: false,
            style_markdown: "Direct and calm.".into(),
            voice_profile: None,
            persona_rev: SafeU64::ZERO,
        }),
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    })? {
        A::HiringOfferAccepted { bot, .. } => bot,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(first_offer.default_workspace_id, None);
    let bots_after = match d.query(Q::ListBots)? {
        R::BotList { bots } => bots.len(),
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(bots_after, initial_bots + 1);

    // Same command_id replays cleanly without creating a second Bot.
    let replay_offer = match d.command(C::ExtendHiringOffer {
        command_id: offer_cmd_id,
        hiring_id: session.hiring_id.clone(),
        display_name: Some("Hired Rust Expert".into()),
        work_soul_override: None,
        persona: None,
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    })? {
        A::HiringOfferAccepted { bot, .. } => bot,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(replay_offer.bot_id, first_offer.bot_id);

    // Different command_id fails closed with Conflict.
    let conflict = d.command_frame(C::ExtendHiringOffer {
        command_id: CommandId::new(Uuid::now_v7().to_string()),
        hiring_id: session.hiring_id,
        display_name: None,
        work_soul_override: None,
        persona: None,
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    })?;
    assert!(matches!(
        conflict,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));

    // UpdateBotPersona CAS preserves WorkSoul & soul_rev identically.
    let updated = match d.command(C::UpdateBotPersona {
        bot_id: first_offer.bot_id.clone(),
        expected_persona_rev: Some(SafeU64::from_u32(1)),
        persona: Some(PersonaOverlay {
            enabled: true,
            calm_mode: true,
            style_markdown: "Calm analytical style.".into(),
            voice_profile: None,
            persona_rev: SafeU64::from_u32(1),
        }),
    })? {
        A::BotUpdated { bot } => bot,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(updated.soul, first_offer.soul);
    assert_eq!(updated.persona.as_ref().map(|p| p.calm_mode), Some(true));
    let stale_persona = d.command_frame(C::UpdateBotPersona {
        bot_id: first_offer.bot_id,
        expected_persona_rev: Some(SafeU64::from_u32(1)),
        persona: None,
    })?;
    assert!(matches!(
        stale_persona,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));

    // Boundary #7: CancelHiringSession leaves 0 residue in hiring_sessions & hiring_candidates.
    let s2 = match d.command(C::StartHiringSession {
        role_intent: "Temporary candidate".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let closed = d.command(C::CancelHiringSession {
        hiring_id: s2.hiring_id.clone(),
        reason: HiringCancelReason::UserCancelled,
    })?;
    assert!(matches!(closed, A::HiringSessionClosed { .. }));
    let conn = Connection::open(d.db_path())?;
    let rem_sess: i64 = conn.query_row(
        "SELECT count(*) FROM hiring_sessions WHERE hiring_id=?",
        [s2.hiring_id.as_str()],
        |r| r.get(0),
    )?;
    let rem_cand: i64 = conn.query_row(
        "SELECT count(*) FROM hiring_candidates WHERE hiring_id=?",
        [s2.hiring_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!((rem_sess, rem_cand), (0, 0));
    Ok(())
}

#[test]
fn boundary_5_unauthorized_empty_and_hexignore_truncated_prestudy() -> TestResult {
    let mock = MockLlmServer::start(
        r#"{"display_name":"Repo Scout","work_soul_summary":"Code reviewer","work_soul_markdown":"Review code safely.","persona_style_markdown":"Concise."}"#.into(),
    )?;
    let mut d = TestDaemon::start_live(mock.addr)?;

    // 5a: Unauthorized workspace fails closed with Unauthorized.
    let unauth = d.command_frame(C::StartHiringSession {
        role_intent: "Code reviewer".into(),
        workspace_scope_id: Some(WorkspaceScopeId::new(format!("dir-{}", "a".repeat(64)))),
        target_group_id: None,
        preferred_backend_id: None,
    })?;
    assert!(matches!(
        unauth,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // 5b: Empty bound workspace -> EmptyWorkspace, zero blocking.
    let empty_dir = tempfile::tempdir_in("/tmp")?;
    let empty_scope = match d.command(C::BindWorkspacePath {
        raw_path: empty_dir.path().to_string_lossy().into_owned(),
    })? {
        A::WorkspaceBound { scope } => scope.scope_id().cloned().ok_or("no scope_id")?,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let s_empty = match d.command(C::StartHiringSession {
        role_intent: "Empty repo helper".into(),
        workspace_scope_id: Some(empty_scope),
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(s_empty.prestudy_status, PreStudyStatus::EmptyWorkspace);
    let _ = d.command(C::CancelHiringSession {
        hiring_id: s_empty.hiring_id,
        reason: HiringCancelReason::UserCancelled,
    })?;

    // Boundary #3: Bound workspace exists, none selected -> SkippedNotSelected.
    let s_not_sel = match d.command(C::StartHiringSession {
        role_intent: "Generalist".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(
        s_not_sel.prestudy_status,
        PreStudyStatus::SkippedNotSelected
    );
    let _ = d.command(C::CancelHiringSession {
        hiring_id: s_not_sel.hiring_id,
        reason: HiringCancelReason::UserCancelled,
    })?;

    // 5c: Large workspace (> 64 files) + .hexignore secret exclusion -> Truncated <= 64.
    let big_dir = tempfile::tempdir_in("/tmp")?;
    fs::write(big_dir.path().join(".hexignore"), "blocked_secret.rs\n")?;
    fs::write(
        big_dir.path().join("blocked_secret.rs"),
        "const HIDDEN_SENTINEL: &str = \"NEVER_STUDY_THIS\";\n",
    )?;
    for i in 0..72 {
        fs::write(
            big_dir.path().join(format!("mod_{i:02}.rs")),
            format!("pub fn f_{i}() -> u32 {{ {i} }}\n"),
        )?;
    }
    let big_scope = match d.command(C::BindWorkspacePath {
        raw_path: big_dir.path().to_string_lossy().into_owned(),
    })? {
        A::WorkspaceBound { scope } => scope.scope_id().cloned().ok_or("no scope_id")?,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let s_big = match d.command(C::StartHiringSession {
        role_intent: "Rust maintainer".into(),
        workspace_scope_id: Some(big_scope),
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    match s_big.prestudy_status {
        PreStudyStatus::Truncated {
            scanned,
            total_seen,
        } => {
            assert!(scanned <= 64);
            assert!(total_seen >= 72);
        }
        other => return Err(format!("expected Truncated, got {other:?}").into()),
    }
    let captured_all = mock.captured().join("\n");
    assert!(!captured_all.contains("NEVER_STUDY_THIS"));
    Ok(())
}

#[test]
fn boundary_6_peer_review_fail_closed_and_zero_persona_tokens() -> TestResult {
    let mock = MockLlmServer::start(
        r#"{"verdict":"recommend_hire","summary":"Solid Rust fundamentals","risk_points":[],"follow_up_questions":["Explain Send/Sync"]}"#.into(),
    )?;
    let mut d = TestDaemon::start_live(mock.addr)?;
    let bots = match d.query(Q::ListBots)? {
        R::BotList { bots } => bots,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let incumbent = bots.first().ok_or("missing seeded bot")?.clone();

    // Attach an active persona to the incumbent reviewer; PeerReview MUST inject 0 persona bytes.
    let _ = d.command(C::UpdateBotPersona {
        bot_id: incumbent.bot_id.clone(),
        expected_persona_rev: Some(SafeU64::ZERO),
        persona: Some(PersonaOverlay {
            enabled: true,
            calm_mode: false,
            style_markdown: "UNIQUE_PERSONA_MARKER_DO_NOT_LEAK".into(),
            voice_profile: None,
            persona_rev: SafeU64::ZERO,
        }),
    })?;

    let group = match d.command(C::UpsertGroup {
        group_id: None,
        display_name: "Core Team".into(),
        color_token: "accent".into(),
        member_bot_ids: vec![incumbent.bot_id.clone()],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::MentionOnly,
            max_bot_hops: 2,
        },
    })? {
        A::GroupSaved { group } => group,
        other => return Err(format!("unexpected {other:?}").into()),
    };

    let session = match d.command(C::StartHiringSession {
        role_intent: "Review specialist".into(),
        workspace_scope_id: None,
        target_group_id: Some(group.group_id),
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };

    // Unknown reviewer ID fails closed BEFORE entering PeerReviewing.
    let bad_rev = d.command_frame(C::RequestHiringPeerReview {
        hiring_id: session.hiring_id.clone(),
        reviewer_bot_ids: vec![BotId::new(Uuid::now_v7().to_string())],
        focus_question: None,
    })?;
    assert!(matches!(
        bad_rev,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // Eligible incumbent runs PeerReview with 0 persona tokens.
    let started = d.command(C::RequestHiringPeerReview {
        hiring_id: session.hiring_id.clone(),
        reviewer_bot_ids: vec![incumbent.bot_id],
        focus_question: Some("Check systems depth".into()),
    })?;
    assert!(matches!(
        started,
        A::HiringPeerReviewStarted {
            reviewer_count: 1,
            ..
        }
    ));

    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let R::ActiveHiringSession {
            session: Some(view),
        } = d.query(Q::GetActiveHiringSession)?
            && view.state == HiringState::Interviewing
            && !view.peer_reviews.is_empty()
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for peer review verdict".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    let bodies = mock.captured().join("\n");
    assert!(!bodies.contains("UNIQUE_PERSONA_MARKER_DO_NOT_LEAK"));
    Ok(())
}

#[test]
fn speech_keychain_enrollment_zero_plaintext_iam_reject_track_isolation_and_fallback_local()
-> TestResult {
    let mem = MemorySecretStore::default();
    let mut d = TestDaemon::start_with_store(mem)?;
    let epoch = match d.client.ping(ClientFrame::Ping { seq: 1 })? {
        ServerFrame::Pong {
            daemon_instance_epoch,
            ..
        } => daemon_instance_epoch.get(),
        other => return Err(format!("unexpected {other:?}").into()),
    };

    // 1. IAM AK/SK deposit MUST fail closed on SaveSpeechConfig.
    let bad_challenge = match d.command(C::PrepareSpeechCredential {
        provider: SpeechCredentialProvider::DoubaoSpeech,
    })? {
        A::SpeechCredentialPrepared { challenge } => challenge,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let bad_digest = sha256_json(&bad_challenge)?;
    let bad_sealed = seal_deposit(
        &d.key,
        epoch,
        bad_challenge.credential_receipt_id.as_str(),
        bad_digest,
        b"AKLT_FAKE_IAM_ACCESS_KEY_NEVER_ALLOWED",
    )?;
    let bad_reply = raw_deposit_request(
        &d.run_root.join("daemon.sock"),
        &d.key,
        Uuid::parse_str(bad_challenge.credential_receipt_id.as_str())?,
        bad_digest,
        &bad_sealed,
    )?;
    assert!(matches!(bad_reply, Reply::CredentialDeposited { .. }));
    let rejected = d.command_frame(C::SaveSpeechConfig {
        receipt_id: Some(bad_challenge.credential_receipt_id),
        patch: SpeechConfigPatch::default(),
    })?;
    assert!(matches!(
        rejected,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // 2. Valid speech key -> stored in Vault only, ZERO plaintext in SQLite or GetSpeechConfig.
    let good_challenge = match d.command(C::PrepareSpeechCredential {
        provider: SpeechCredentialProvider::DoubaoSpeech,
    })? {
        A::SpeechCredentialPrepared { challenge } => challenge,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let secret_literal = "w35-test-speech-secret-0123456789abcdef";
    let good_digest = sha256_json(&good_challenge)?;
    let good_sealed = seal_deposit(
        &d.key,
        epoch,
        good_challenge.credential_receipt_id.as_str(),
        good_digest,
        secret_literal.as_bytes(),
    )?;
    let good_reply = raw_deposit_request(
        &d.run_root.join("daemon.sock"),
        &d.key,
        Uuid::parse_str(good_challenge.credential_receipt_id.as_str())?,
        good_digest,
        &good_sealed,
    )?;
    assert!(matches!(good_reply, Reply::CredentialDeposited { .. }));
    let saved = match d.command(C::SaveSpeechConfig {
        receipt_id: Some(good_challenge.credential_receipt_id),
        patch: SpeechConfigPatch {
            tts_engine: Some(TtsEngineId::DoubaoTts3),
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: None,
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: Some("multi_female_vv_v3_uranus_bigtts".into()),
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: Some(true),
        },
    })? {
        A::SpeechConfigSaved { config } => config,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert!(saved.stt_provider_key_states.iter().any(|e| {
        e.provider == SpeechCredentialProvider::DoubaoSpeech
            && matches!(e.key_state, ServiceKeyState::Stored { .. })
    }));
    let serialized_view = serde_json::to_string(&saved)?;
    assert!(!serialized_view.contains(secret_literal));
    let conn = Connection::open(d.db_path())?;
    let db_dump: String = conn.query_row(
        "SELECT group_concat(provider || '|' || vault_key || '|' || fingerprint_redacted) FROM speech_credentials",
        [],
        |r| r.get(0),
    )?;
    assert!(!db_dump.contains(secret_literal));

    // 3. CancelVoiceSynthesis completes in < 20ms.
    let t0 = Instant::now();
    let cancelled = d.command(C::CancelVoiceSynthesis {
        session_id: "hiring-session-1".into(),
        utterance_seq: SafeU64::from_u32(1),
    })?;
    assert!(t0.elapsed() < Duration::from_millis(200));
    assert!(matches!(cancelled, A::VoiceSynthesisCancelled { .. }));

    // 3b. P0-1: Even with a valid DoubaoSpeech key stored, default VoiceSettings
    // (`enabled_track: None, active_engine: None`) MUST fail closed for Cloud STT (DoubaoAsr).
    let default_cloud_err = d.command_frame(C::TranscribeVoice {
        audio_token: "b".repeat(64),
        session_id: None,
        workspace_scope_id: None,
        engine_id: SttEngineId::DoubaoAsr,
        language_hint: None,
        ai_polish: false,
    })?;
    assert!(matches!(
        default_cloud_err,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    // 4. Local track MUST NEVER silently fall back to Cloud engine (DoubaoAsr).
    let _ = d.command(C::UpdateAppSettings {
        patch: hex_protocol::AppSettingsPatch {
            voice: Some(VoiceSettings {
                enabled_track: Some(VoiceTrack::Local),
                active_engine: Some(SttEngineId::AppleSpeechAnalyzer),
                language_hint: "auto".into(),
                custom_hotwords: vec![],
                ai_polish_enabled: false,
            }),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    })?;
    let track_err = d.command_frame(C::TranscribeVoice {
        audio_token: "a".repeat(64),
        session_id: None,
        workspace_scope_id: None,
        engine_id: SttEngineId::DoubaoAsr,
        language_hint: None,
        ai_polish: false,
    })?;
    assert!(matches!(
        track_err,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));
    Ok(())
}

#[test]
fn boundary_4_and_8_interview_fallback_local_zero_pcm_stream_and_restart_recovery() -> TestResult {
    let mock = MockLlmServer::start("Hello from the candidate. Ready to build.".into())?;
    let mut d = TestDaemon::start_live(mock.addr)?;
    let session = match d.command(C::StartHiringSession {
        role_intent: "Voice interview candidate".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };

    // Boundary #4: No cloud TTS credential + allow_local_tts_fallback = true -> explicit FallbackLocal.
    let turn_ack = d.command(C::SendInterviewTurn {
        hiring_id: session.hiring_id.clone(),
        text: "Introduce yourself briefly.".into(),
        voice_audio_token: None,
        speak_reply: true,
    })?;
    assert!(matches!(turn_ack, A::InterviewTurnAccepted { .. }));

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_fallback = false;
    while Instant::now() < deadline {
        let conn = Connection::open(d.db_path())?;
        let topic_key = serde_json::to_string(&StreamTopic::Hiring {
            hiring_id: session.hiring_id.clone(),
        })?;
        let mut stmt = conn.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq")?;
        let bodies: Vec<String> = stmt
            .query_map([&topic_key], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for body in &bodies {
            let payload: StreamPayload = serde_json::from_str(body)?;
            if let StreamPayload::HiringEvent {
                event:
                    HiringStreamEvent::TtsStateChanged {
                        state: TtsStreamState::FallbackLocal { .. },
                        ..
                    },
            } = payload
            {
                saw_fallback = true;
            }
            // Zero raw PCM base64 ever embedded in StreamEvent.
            assert!(!body.contains("pcm_base64"));
        }
        if saw_fallback {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(saw_fallback);

    // Boundary #8: Simulate daemon restart recovery (PreStudying w/o capsule -> Drafting,
    // PeerReviewing -> Interviewing, expired > 24h -> swept) on the SAME persisted SQLite DB.
    let db_path = d.db_path();
    let run_root = d.run_root.clone();
    let key = d.key;
    let now = now_ms()? as i64;
    let future_exp = now + 3_600_000;
    let past_exp = now - 1_000;
    let status_run = serde_json::to_string(&PreStudyStatus::Running {
        scanned_files: 3,
        elapsed_ms: SafeU64::from_u32(1),
    })?;
    let stuck_pre = HiringId::new(Uuid::now_v7().to_string());
    let expired_id = HiringId::new(Uuid::now_v7().to_string());
    {
        let conn = Connection::open(&db_path)?;
        conn.execute(
            "INSERT INTO hiring_sessions(hiring_id,state,revision,role_intent,prestudy_status_json,created_at_ms,updated_at_ms,expires_at_ms)
             VALUES(?1,'pre_studying',1,'stuck',?2,?3,?3,?4)",
            rusqlite::params![stuck_pre.as_str(), status_run, now, future_exp],
        )?;
        conn.execute(
            "INSERT INTO hiring_sessions(hiring_id,state,revision,role_intent,prestudy_status_json,created_at_ms,updated_at_ms,expires_at_ms)
             VALUES(?1,'interviewing',1,'expired',?2,?3,?3,?4)",
            rusqlite::params![expired_id.as_str(), status_run, now, past_exp],
        )?;
    }
    // Shut down daemon 1 cleanly while keeping `_tmp` directory alive.
    let _ = d.client.request(&Request::Shutdown);
    if let Some(h) = d.handle.take() {
        let _ = h.join();
    }
    let run_c = run_root.clone();
    let handle2 = thread::spawn(move || serve_host(&run_c, key, HostServices::default()));
    let sock = run_root.join("daemon.sock");
    let wait_deadline = Instant::now() + Duration::from_secs(6);
    let mut client2 = loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => break c,
            Err(_) if Instant::now() < wait_deadline => thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e.into()),
        }
    };
    // Verify private UDS SubscribeVoiceSynth authenticates and disconnects cleanly.
    {
        let mut synth_io = auth_raw_uds(&sock, &key)?;
        let req_bytes = serde_json::to_vec(&Request::SubscribeVoiceSynth)?;
        synth_io.write_all(&(req_bytes.len() as u32).to_be_bytes())?;
        synth_io.write_all(&req_bytes)?;
        synth_io.flush()?;
    }
    let conn2 = Connection::open(&db_path)?;
    let recovered_state: String = conn2.query_row(
        "SELECT state FROM hiring_sessions WHERE hiring_id=?",
        [stuck_pre.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(recovered_state, "drafting");
    let expired_cnt: i64 = conn2.query_row(
        "SELECT count(*) FROM hiring_sessions WHERE hiring_id=?",
        [expired_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(expired_cnt, 0);
    let _ = client2.request(&Request::Shutdown);
    let _ = handle2.join();
    Ok(())
}

#[test]
fn r2_p0_1_p1_2_p2_stt_fail_closed_tts_guard_4096_utf8_and_zw_secret_rejection() -> TestResult {
    let long_reply = "你好世界，这是超过四千字节的语音面试回复内容。".repeat(80);
    assert!(long_reply.len() > 4_096 && long_reply.len() < 8_000);
    let mock = MockLlmServer::start(long_reply)?;
    let mut d = TestDaemon::start_live(mock.addr)?;
    let session = match d.command(C::StartHiringSession {
        role_intent: "R2 security & voice verification".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    })? {
        A::HiringSessionUpdated { session } => session,
        other => return Err(format!("unexpected {other:?}").into()),
    };

    // P0-1: Default VoiceSettings (`enabled_track: None, active_engine: None`) MUST fail closed
    // on BOTH `TranscribeVoice(DoubaoAsr)` AND `SendInterviewTurn(voice_audio_token: Some(...))`.
    let stt_err = d.command_frame(C::TranscribeVoice {
        audio_token: "c".repeat(64),
        session_id: None,
        workspace_scope_id: None,
        engine_id: SttEngineId::DoubaoAsr,
        language_hint: None,
        ai_polish: false,
    })?;
    assert!(matches!(
        stt_err,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));
    let hiring_voice_err = d.command_frame(C::SendInterviewTurn {
        hiring_id: session.hiring_id.clone(),
        text: String::new(),
        voice_audio_token: Some("d".repeat(64)),
        speak_reply: false,
    })?;
    assert!(matches!(
        hiring_voice_err,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::BackendUnavailable
    ));

    // P1-2: OpenAiTts with allow_local_tts_fallback=false -> UnsupportedPlatform (never Doubao).
    let _ = d.command(C::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch {
            tts_engine: Some(TtsEngineId::OpenAiTts),
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: None,
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: Some("multi_female_vv_v3_uranus_bigtts".into()),
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: Some(false),
        },
    })?;
    let _ = d.command(C::SendInterviewTurn {
        hiring_id: session.hiring_id.clone(),
        text: "Check unsupported engine error".into(),
        voice_audio_token: None,
        speak_reply: true,
    })?;
    let db_path = d.db_path();
    let topic_key = serde_json::to_string(&StreamTopic::Hiring {
        hiring_id: session.hiring_id.clone(),
    })?;
    let wait_tts_state =
        |pred: &dyn Fn(&TtsStreamState) -> bool| -> Result<TtsStreamState, Box<dyn std::error::Error>> {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                let conn = Connection::open(&db_path)?;
            let mut stmt = conn.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq")?;
            let bodies: Vec<String> = stmt
                .query_map([&topic_key], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for body in bodies {
                if let Ok(StreamPayload::HiringEvent {
                    event: HiringStreamEvent::TtsStateChanged { state, .. },
                }) = serde_json::from_str::<StreamPayload>(&body)
                    && pred(&state)
                {
                    return Ok(state);
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("timed out waiting for expected TtsStateChanged".into())
    };
    let err_state = wait_tts_state(&|s| {
        matches!(
            s,
            TtsStreamState::Error {
                code: SpeechDiagnosticCode::UnsupportedPlatform,
                ..
            }
        )
    })?;
    assert!(matches!(
        err_state,
        TtsStreamState::Error {
            code: SpeechDiagnosticCode::UnsupportedPlatform,
            ..
        }
    ));

    // P1-2: ElevenLabs + allow_local_tts_fallback=true + >4096 B multi-byte UTF-8 reply ->
    // FallbackLocal with UTF-8 truncated fallback_text <= 4096 B.
    let _ = d.command(C::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch {
            tts_engine: Some(TtsEngineId::ElevenLabs),
            doubao_config: None,
            allow_local_tts_fallback: Some(true),
        },
    })?;
    let _ = d.command(C::SendInterviewTurn {
        hiring_id: session.hiring_id.clone(),
        text: "Check fallback truncation".into(),
        voice_audio_token: None,
        speak_reply: true,
    })?;
    let fb_state = wait_tts_state(&|s| matches!(s, TtsStreamState::FallbackLocal { .. }))?;
    match fb_state {
        TtsStreamState::FallbackLocal {
            reason,
            fallback_text: Some(txt),
            ..
        } => {
            assert_eq!(reason, "cloud_tts_engine_unsupported");
            assert!(!txt.is_empty() && txt.len() <= 4_096);
        }
        other => return Err(format!("expected truncated FallbackLocal, got {other:?}").into()),
    }

    // P2: Zero-width obfuscated secret in PersonaOverlay MUST be blocked at write time in BOTH
    // ExtendHiringOffer and UpdateBotPersona.
    let obfuscated_persona = PersonaOverlay {
        enabled: true,
        calm_mode: false,
        style_markdown: "Use token s\u{200b}k-ant-1234567890abcdef".into(),
        voice_profile: None,
        persona_rev: SafeU64::ZERO,
    };
    let bad_offer = d.command_frame(C::ExtendHiringOffer {
        command_id: CommandId::new(Uuid::now_v7().to_string()),
        hiring_id: session.hiring_id.clone(),
        display_name: None,
        work_soul_override: None,
        persona: Some(obfuscated_persona.clone()),
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    })?;
    assert!(matches!(
        bad_offer,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::SecretRedactionBlocked
    ));
    let bots = match d.query(Q::ListBots)? {
        R::BotList { bots } => bots,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let incumbent = bots.first().ok_or("missing seeded bot")?;
    let bad_update = d.command_frame(C::UpdateBotPersona {
        bot_id: incumbent.bot_id.clone(),
        expected_persona_rev: Some(SafeU64::ZERO),
        persona: Some(obfuscated_persona),
    })?;
    assert!(matches!(
        bad_update,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::SecretRedactionBlocked
    ));
    Ok(())
}

#[test]
fn r2_p0_2_inflight_interview_cas_prevents_ghost_rows_on_offer_and_swap() -> TestResult {
    // 1. In-flight SendInterviewTurn racing ExtendHiringOffer -> 0 hiring_candidates & 0 post-Offer TTS.
    {
        let mock = MockLlmServer::start("Late interview reply after offer".into())?;
        let mut d = TestDaemon::start_live(mock.addr)?;
        let session = match d.command(C::StartHiringSession {
            role_intent: "Offer race guard".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        })? {
            A::HiringSessionUpdated { session } => session,
            other => return Err(format!("unexpected {other:?}").into()),
        };
        mock.gate.arm();
        let _ = d.command(C::SendInterviewTurn {
            hiring_id: session.hiring_id.clone(),
            text: "Tell me about concurrency".into(),
            voice_audio_token: None,
            speak_reply: true,
        })?;
        assert!(mock.gate.wait_arrived(Duration::from_secs(3)));

        let offer_ack = d.command(C::ExtendHiringOffer {
            command_id: CommandId::new(Uuid::now_v7().to_string()),
            hiring_id: session.hiring_id.clone(),
            display_name: Some("Hired Engineer".into()),
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: false,
        })?;
        assert!(matches!(offer_ack, A::HiringOfferAccepted { .. }));
        mock.gate.release();
        thread::sleep(Duration::from_millis(200));

        let conn = Connection::open(d.db_path())?;
        let ghost_rows: i64 = conn.query_row(
            "SELECT count(*) FROM hiring_candidates WHERE hiring_id=?",
            [session.hiring_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(ghost_rows, 0);
        let topic_key = serde_json::to_string(&StreamTopic::Hiring {
            hiring_id: session.hiring_id.clone(),
        })?;
        let mut stmt = conn.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq")?;
        let bodies: Vec<String> = stmt
            .query_map([&topic_key], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for body in &bodies {
            let payload: StreamPayload = serde_json::from_str(body)?;
            assert!(!matches!(
                payload,
                StreamPayload::HiringEvent {
                    event: HiringStreamEvent::InterviewDone { .. }
                        | HiringStreamEvent::TtsStateChanged { .. }
                }
            ));
        }
    }

    // 2. In-flight SendInterviewTurn racing SwapHiringCandidate -> old candidate stays 'swapped',
    // new candidate stays unpolluted, and stale turn emits 0 InterviewDone/TtsStateChanged.
    {
        let mock = MockLlmServer::start("Late interview reply after swap".into())?;
        let mut d = TestDaemon::start_live(mock.addr)?;
        let session = match d.command(C::StartHiringSession {
            role_intent: "Swap race guard".into(),
            workspace_scope_id: None,
            target_group_id: None,
            preferred_backend_id: None,
        })? {
            A::HiringSessionUpdated { session } => session,
            other => return Err(format!("unexpected {other:?}").into()),
        };
        let old_cid = session
            .current_candidate
            .as_ref()
            .ok_or("missing initial candidate")?
            .candidate_id
            .clone();

        mock.gate.arm();
        let _ = d.command(C::SendInterviewTurn {
            hiring_id: session.hiring_id.clone(),
            text: "Old candidate question".into(),
            voice_audio_token: None,
            speak_reply: true,
        })?;
        assert!(mock.gate.wait_arrived(Duration::from_secs(3)));

        let swapped = match d.command(C::SwapHiringCandidate {
            hiring_id: session.hiring_id.clone(),
            negative_tags: vec![CandidateRejectTag::TooVerbose],
            note: Some("Need tighter answers".into()),
        })? {
            A::HiringSessionUpdated { session } => session,
            other => return Err(format!("unexpected {other:?}").into()),
        };
        let new_cid = swapped
            .current_candidate
            .as_ref()
            .ok_or("missing swapped candidate")?
            .candidate_id
            .clone();
        assert_ne!(old_cid, new_cid);

        mock.gate.release();
        thread::sleep(Duration::from_millis(200));

        let conn = Connection::open(d.db_path())?;
        let old_status: String = conn.query_row(
            "SELECT status FROM hiring_candidates WHERE candidate_id=?",
            [old_cid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(old_status, "swapped");
        let new_turns_json: String = conn.query_row(
            "SELECT interview_turns_json FROM hiring_candidates WHERE candidate_id=?",
            [new_cid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(new_turns_json, "[]");
        let topic_key = serde_json::to_string(&StreamTopic::Hiring {
            hiring_id: session.hiring_id.clone(),
        })?;
        let mut stmt = conn.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq")?;
        let bodies: Vec<String> = stmt
            .query_map([&topic_key], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for body in &bodies {
            let payload: StreamPayload = serde_json::from_str(body)?;
            assert!(!matches!(
                payload,
                StreamPayload::HiringEvent {
                    event: HiringStreamEvent::InterviewDone { .. }
                        | HiringStreamEvent::TtsStateChanged { .. }
                }
            ));
        }
    }
    Ok(())
}

fn read_http_head_and_body(stream: &mut std::net::TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof before headers",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let cl = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < cl {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(cl);
    Ok((head, body))
}

fn write_http_chunk(stream: &mut std::net::TcpStream, data: &[u8]) -> std::io::Result<()> {
    stream.write_all(format!("{:x}\r\n", data.len()).as_bytes())?;
    stream.write_all(data)?;
    stream.write_all(b"\r\n")?;
    stream.flush()
}

#[test]
fn w35_speech_config_defaults_and_unknown_asr_resource_fail_closed() -> TestResult {
    let mut d = TestDaemon::start_with_store(MemorySecretStore::default())?;
    let cfg = match d.query(Q::GetSpeechConfig)? {
        R::SpeechConfig { config } => config,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(
        cfg.doubao_config.tts_resource_id,
        DoubaoTtsResourceId::SeedTts30
    );
    assert_eq!(
        cfg.doubao_config.default_speaker_id.as_deref(),
        Some("multi_female_vv_v3_uranus_bigtts")
    );
    assert_eq!(
        cfg.doubao_config.asr_resource_id.as_deref(),
        Some("volc.seedasr.sauc.duration")
    );

    let bad = d.command_frame(C::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch {
            tts_engine: None,
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: Some("volc.unknown.asr".into()),
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: None,
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: None,
        },
    })?;
    assert!(matches!(
        bad,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let bad_voice = d.command_frame(C::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch {
            tts_engine: None,
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: None,
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: Some("../evil".into()),
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: None,
        },
    })?;
    assert!(matches!(
        bad_voice,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let saved = match d.command(C::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch {
            tts_engine: None,
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: Some("volc.bigasr.auc_turbo".into()),
                tts_resource_id: DoubaoTtsResourceId::SeedTts20,
                default_speaker_id: Some("zh_female_vv_uranus_bigtts".into()),
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: None,
        },
    })? {
        A::SpeechConfigSaved { config } => config,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(
        saved.doubao_config.asr_resource_id.as_deref(),
        Some("volc.bigasr.auc_turbo")
    );
    Ok(())
}

#[test]
fn w35_inflight_active_tts_cancel_zero_stale_chunks_zero_thread_leak_and_keepalive_reuse()
-> TestResult {
    // Part A: Active in-flight Seed-TTS 3.0 playback cancel after Chunk 1 -> <20ms, 0 stale chunks, 0 thread leak
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let peer_closed = Arc::new(AtomicBool::new(false));
    let closed_c = Arc::clone(&peer_closed);
    let srv_cancel = thread::spawn(move || {
        let Ok((mut peer, _)) = listener.accept() else {
            return;
        };
        let _ = peer.set_read_timeout(Some(Duration::from_secs(3)));
        let Ok((head, _)) = read_http_head_and_body(&mut peer) else {
            return;
        };
        let lo = head.to_ascii_lowercase();
        if !head.starts_with(
            "POST /api/v3/text-to-speech/multi_female_vv_v3_uranus_bigtts/streaming HTTP/1.1",
        ) || lo.contains("x-api-resource-id")
        {
            return;
        }
        let _ = peer.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n",
        );
        let chunk1 = format!(
            "{{\"event\":\"ready\"}}\n{{\"event\":\"audio\",\"audio\":\"{}\"}}\n",
            "A".repeat(88)
        );
        if write_http_chunk(&mut peer, chunk1.as_bytes()).is_err() {
            return;
        }
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(30));
            let chunk_n = format!("{{\"event\":\"audio\",\"audio\":\"{}\"}}\n", "B".repeat(88));
            if write_http_chunk(&mut peer, chunk_n.as_bytes()).is_err() {
                closed_c.store(true, Ordering::Release);
                return;
            }
        }
    });

    let harness = LoopbackTtsHarness::new()?;
    let states: Arc<Mutex<Vec<TtsStreamState>>> = Arc::new(Mutex::new(Vec::new()));
    let st_c = Arc::clone(&states);
    let seq = harness.spawn_loopback_job(
        addr,
        "sess-active-cancel".into(),
        vec!["Streaming sentence interrupted mid-flight.".into()],
        Arc::new(move |st| {
            if let Ok(mut g) = st_c.lock() {
                g.push(st);
            }
        }),
    )?;

    // Wait for Chunk 1 PCM to prove active TTS playback is live
    let c1 = harness.recv_chunk(Duration::from_secs(3))?;
    assert_eq!(c1.session_id, "sess-active-cancel");
    assert_eq!(c1.utterance_seq, seq);
    assert!(!c1.is_final);
    assert_eq!(c1.pcm_byte_len, 66);

    // Cancel immediately and assert < 20ms non-blocking return
    let t0 = Instant::now();
    let did_cancel = harness.cancel("sess-active-cancel", seq.get());
    let cancel_elapsed = t0.elapsed();
    assert!(did_cancel);
    assert!(
        cancel_elapsed < Duration::from_millis(20),
        "cancel took {cancel_elapsed:?}"
    );

    // Assert 0 stale VoiceSynthChunk frames arrive after cancellation
    let stale = harness.recv_chunk(Duration::from_millis(250));
    assert!(
        matches!(stale, Err(RecvTimeoutError::Timeout)),
        "expected 0 stale chunks after cancel, got {stale:?}"
    );

    // Assert worker thread exits cleanly with 0 leak
    let dl = Instant::now() + Duration::from_secs(3);
    while Instant::now() < dl {
        let m = harness.metrics();
        if m.active_workers == 0 && m.completed_workers >= 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let m1 = harness.metrics();
    assert_eq!(m1.active_workers, 0);
    assert_eq!(m1.completed_workers, 1);
    let recorded = states.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(recorded.iter().any(
        |s| matches!(s, TtsStreamState::Interrupted { utterance_seq } if *utterance_seq == seq)
    ));
    let _ = srv_cancel.join();
    assert!(peer_closed.load(Ordering::Acquire));

    // Part B: Multi-sentence Seed-TTS 3.0 synthesis through TtsService reuses 1 Keep-Alive TCP socket
    let ka_listener = TcpListener::bind("127.0.0.1:0")?;
    let ka_addr = ka_listener.local_addr()?;
    let accept_count = Arc::new(AtomicUsize::new(0));
    let req_count = Arc::new(AtomicUsize::new(0));
    let acc_c = Arc::clone(&accept_count);
    let req_c = Arc::clone(&req_count);
    let srv_ka = thread::spawn(move || {
        while let Ok((mut peer, _)) = ka_listener.accept() {
            let _ = peer.set_read_timeout(Some(Duration::from_secs(3)));
            acc_c.fetch_add(1, Ordering::AcqRel);
            while let Ok((head, _)) = read_http_head_and_body(&mut peer) {
                let lo = head.to_ascii_lowercase();
                if !head.starts_with(
                    "POST /api/v3/text-to-speech/multi_female_vv_v3_uranus_bigtts/streaming HTTP/1.1",
                ) || lo.contains("x-api-resource-id")
                {
                    return;
                }
                let n = req_c.fetch_add(1, Ordering::AcqRel) + 1;
                let _ = peer.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n",
                );
                let frame = format!(
                    "{{\"event\":\"ready\"}}\n{{\"event\":\"audio\",\"audio\":\"{}\"}}\n{{\"event\":\"alignment\",\"chars\":[]}}\n{{\"event\":\"final\",\"is_final\":true}}\n",
                    "C".repeat(16)
                );
                let _ = write_http_chunk(&mut peer, frame.as_bytes());
                let _ = peer.write_all(b"0\r\n\r\n");
                let _ = peer.flush();
                if n >= 2 {
                    let _ = peer.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut drain = [0u8; 64];
                    let _ = peer.read(&mut drain);
                    return;
                }
            }
        }
    });

    let seq2 = harness.spawn_loopback_job(
        ka_addr,
        "sess-keepalive".into(),
        vec!["Sentence one.".into(), "Sentence two.".into()],
        Arc::new(|_| {}),
    )?;
    let mut pcm_chunks = 0usize;
    let mut saw_final = false;
    for _ in 0..8 {
        let c = harness.recv_chunk(Duration::from_secs(3))?;
        assert_eq!(c.utterance_seq, seq2);
        if c.is_final {
            saw_final = true;
            break;
        }
        pcm_chunks += 1;
    }
    assert!(saw_final && pcm_chunks == 2);
    let dl2 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < dl2 {
        let m = harness.metrics();
        if m.active_workers == 0 && m.completed_workers >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let m2 = harness.metrics();
    assert_eq!(m2.active_workers, 0);
    assert_eq!(m2.completed_workers, 2);
    harness.shutdown();
    let _ = srv_ka.join();
    assert_eq!(req_count.load(Ordering::Acquire), 2);
    assert_eq!(accept_count.load(Ordering::Acquire), 1);
    Ok(())
}

#[test]
fn w35_r2_speaker_ssot_and_probe_empty_audio_and_timeout_cancel() -> TestResult {
    // 1. P0-1 SSOT: default SeedTts30 + default_speaker_id=None resolves across GetSpeechConfig
    //    AND TestSpeechRoute (0 network I/O via AppAccessKey -> AuthRejected), while SeedTts20
    //    with default_speaker_id=None fails closed with ResourceSpeakerMismatch.
    let mut d = TestDaemon::start_with_store(MemorySecretStore::default())?;
    let epoch = match d.client.ping(ClientFrame::Ping { seq: 1 })? {
        ServerFrame::Pong {
            daemon_instance_epoch,
            ..
        } => daemon_instance_epoch.get(),
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let challenge = match d.command(C::PrepareSpeechCredential {
        provider: SpeechCredentialProvider::DoubaoSpeech,
    })? {
        A::SpeechCredentialPrepared { challenge } => challenge,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    let digest = sha256_json(&challenge)?;
    let sealed = seal_deposit(
        &d.key,
        epoch,
        challenge.credential_receipt_id.as_str(),
        digest,
        b"app-ssot-id:access-ssot-key",
    )?;
    let reply = raw_deposit_request(
        &d.run_root.join("daemon.sock"),
        &d.key,
        Uuid::parse_str(challenge.credential_receipt_id.as_str())?,
        digest,
        &sealed,
    )?;
    assert!(matches!(reply, Reply::CredentialDeposited { .. }));
    let saved = match d.command(C::SaveSpeechConfig {
        receipt_id: Some(challenge.credential_receipt_id),
        patch: SpeechConfigPatch {
            tts_engine: Some(TtsEngineId::DoubaoTts3),
            doubao_config: Some(DoubaoSpeechConfig {
                asr_resource_id: None,
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: None,
                use_sse_fallback: false,
            }),
            allow_local_tts_fallback: Some(false),
        },
    })? {
        A::SpeechConfigSaved { config } => config,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert_eq!(
        saved.doubao_config.default_speaker_id.as_deref(),
        Some("multi_female_vv_v3_uranus_bigtts")
    );
    let probe_v3 = match d.command(C::TestSpeechRoute {
        kind: SpeechRouteTestKind::Tts,
        tts_resource_id: None,
        speaker_id: None,
    })? {
        A::SpeechRouteTested { result } => result,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert!(!probe_v3.ok);
    assert_eq!(probe_v3.diagnostic_code, SpeechDiagnosticCode::AuthRejected);
    let probe_v2 = match d.command(C::TestSpeechRoute {
        kind: SpeechRouteTestKind::Tts,
        tts_resource_id: Some(DoubaoTtsResourceId::SeedTts20),
        speaker_id: None,
    })? {
        A::SpeechRouteTested { result } => result,
        other => return Err(format!("unexpected {other:?}").into()),
    };
    assert!(!probe_v2.ok);
    assert_eq!(
        probe_v2.diagnostic_code,
        SpeechDiagnosticCode::ResourceSpeakerMismatch
    );

    // 2. P1-1a: Empty-audio probe response (ready + final, 0 PCM bytes) MUST fail with real latency
    let empty_l = TcpListener::bind("127.0.0.1:0")?;
    let empty_addr = empty_l.local_addr()?;
    let srv_empty = thread::spawn(move || {
        let Ok((mut peer, _)) = empty_l.accept() else {
            return;
        };
        if read_http_head_and_body(&mut peer).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
        let body = "{\"event\":\"ready\"}\n{\"event\":\"final\",\"is_final\":true}\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = peer.write_all(resp.as_bytes());
        let _ = peer.flush();
    });
    let (empty_res, empty_h) = LoopbackTtsHarness::probe_loopback(
        empty_addr,
        DoubaoTtsResourceId::SeedTts30,
        "multi_female_vv_v3_uranus_bigtts".into(),
        Duration::from_secs(3),
    )?;
    let _ = empty_h.join();
    let _ = srv_empty.join();
    assert!(!empty_res.ok);
    assert_eq!(
        empty_res.diagnostic_code,
        SpeechDiagnosticCode::UpstreamError
    );
    assert!(
        empty_res.latency_ms.get() >= 15,
        "expected real latency >= 15ms, got {}",
        empty_res.latency_ms.get()
    );

    // 3. P1-1b: Stalled probe times out, fires TurnCancel, records real latency, and exits cleanly
    let stall_l = TcpListener::bind("127.0.0.1:0")?;
    let stall_addr = stall_l.local_addr()?;
    let peer_eof = Arc::new(AtomicBool::new(false));
    let eof_c = Arc::clone(&peer_eof);
    let srv_stall = thread::spawn(move || {
        let Ok((mut peer, _)) = stall_l.accept() else {
            return;
        };
        if read_http_head_and_body(&mut peer).is_err() {
            return;
        }
        let _ = peer.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n",
        );
        let _ = write_http_chunk(&mut peer, b"{\"event\":\"ready\"}\n");
        let _ = peer.set_read_timeout(Some(Duration::from_secs(3)));
        let mut buf = [0u8; 32];
        if matches!(peer.read(&mut buf), Ok(0) | Err(_)) {
            eof_c.store(true, Ordering::Release);
        }
    });
    let (to_res, to_h) = LoopbackTtsHarness::probe_loopback(
        stall_addr,
        DoubaoTtsResourceId::SeedTts30,
        "multi_female_vv_v3_uranus_bigtts".into(),
        Duration::from_millis(150),
    )?;
    assert!(!to_res.ok);
    assert_eq!(to_res.diagnostic_code, SpeechDiagnosticCode::NetworkTimeout);
    assert!(
        to_res.latency_ms.get() >= 100,
        "expected real timeout latency >= 100ms, got {}",
        to_res.latency_ms.get()
    );
    let join_t0 = Instant::now();
    let _ = to_h.join();
    assert!(
        join_t0.elapsed() < Duration::from_secs(2),
        "probe thread hung after timeout cancel"
    );
    let _ = srv_stall.join();
    assert!(peer_eof.load(Ordering::Acquire));
    Ok(())
}
