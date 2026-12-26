use super::*;

#[test]
fn ordinary_startup_has_presets_without_configured_services() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let R::ProviderPresetList { presets, .. } = p.query(Q::ListProviderPresets)? else {
        return Err("presets".into());
    };
    assert_eq!(presets.len(), 59);
    assert!(presets.iter().any(|preset| preset.id == "ollama"));
    assert_eq!(
        p.query(Q::ListServices)?,
        R::ServiceList { services: vec![] }
    );
    d.stop()
}

use std::net::{TcpListener, TcpStream};
fn local(server: &TcpListener) -> Test<ServiceDraftInput> {
    Ok(ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: "Lab".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: format!("http://{}", server.local_addr()?),
        local_no_key: true,
    })
}
fn prepare(
    p: &mut Peer,
    draft: ServiceDraftInput,
    expected_rev: Option<SafeU64>,
) -> Test<PreparedServiceDraft> {
    let A::ServicePrepared { prepared } = p.cmd(C::PrepareService {
        draft,
        expected_rev,
        target_service_id: None,
    })?
    else {
        return Err("prepare".into());
    };
    Ok(prepared)
}
pub(super) fn request(server: &TcpListener) -> Test<(TcpStream, String)> {
    let start = Instant::now();
    let mut io = loop {
        if let Ok((io, _)) = server.accept() {
            break io;
        }
        if start.elapsed() > Duration::from_secs(3) {
            return Err("expected local HTTP".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 8192 {
        let mut b = [0];
        io.read_exact(&mut b)?;
        bytes.push(b[0]);
    }
    let headers = String::from_utf8(bytes)?.to_lowercase();
    assert!(!headers.contains("authorization") && !headers.contains("x-api-key"));
    Ok((io, headers))
}
pub(super) fn local_body(server: &TcpListener) -> Test<(TcpStream, String)> {
    let (mut io, headers) = request(server)?;
    assert!(headers.starts_with("post /v1/chat/completions "));
    let len = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    let mut body = vec![0; len];
    io.read_exact(&mut body)?;
    Ok((io, String::from_utf8(body)?))
}
fn refresh_catalog(p: &mut Peer, server: &TcpListener, id: &ServiceId, expand: bool) -> Test {
    let listener = server.try_clone()?;
    let task = std::thread::spawn(move || -> Result<(), String> {
        let (mut io, headers) = request(&listener).map_err(|e| e.to_string())?;
        assert!(headers.starts_with("get /v1/models "));
        let body = if expand {
            r#"{"data":[{"id":"lab-chat"},{"id":"beta"}]}"#
        } else {
            r#"{"data":[{"id":"lab-chat"}]}"#
        };
        write!(io,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())
    });
    p.query(Q::FetchServiceModels {
        service_or_draft_id: id.to_string(),
        cursor: None,
    })?;
    task.join().map_err(|_| "models")??;
    Ok(())
}
fn catalog(server: &TcpListener) -> Test<std::thread::JoinHandle<Result<(), String>>> {
    let server = server.try_clone()?;
    Ok(std::thread::spawn(move || {
        let (mut io, headers) = request(&server).map_err(|e| e.to_string())?;
        assert!(headers.starts_with("get /v1/models "));
        let body = r#"{"data":[{"id":"lab-chat"}]}"#;
        write!(io,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())
    }))
}
pub(super) fn enroll(p: &mut Peer, server: &TcpListener) -> Test<ServiceView> {
    let draft = local(server)?;
    let prepared = prepare(p, draft.clone(), None)?;
    assert_eq!(
        prepared.endpoint_preview,
        format!("{}/v1/chat/completions", draft.base_url)
    );
    assert!(!prepared.requires_credential_enrollment);
    let id = prepared.draft_id.to_string();
    let http = catalog(server)?;
    let A::ServiceTested { result } = p.cmd(C::TestService {
        service_or_draft_id: id.clone(),
        mode: ServiceTestMode::Catalog,
        model_id: Some("lab-chat".into()),
    })?
    else {
        return Err("probe".into());
    };
    http.join().map_err(|_| "probe thread")??;
    assert!(result.reachable && result.model_listed == Some(true));
    let http = catalog(server)?;
    let R::ServiceModelPage { page } = p.query(Q::FetchServiceModels {
        service_or_draft_id: id,
        cursor: None,
    })?
    else {
        return Err("models".into());
    };
    http.join().map_err(|_| "catalog thread")??;
    assert_eq!(page.models[0].id, "lab-chat");
    let create = C::CreateService {
        command_id: next_id().into(),
        draft_id: prepared.draft_id,
        credential_receipt_id: None,
        enabled: true,
    };
    let A::ServiceSaved { service } = p.cmd(create.clone())? else {
        return Err("save".into());
    };
    assert_eq!(service.model_count, 1);
    assert!(p.call(create)?.is_err());
    Ok(service)
}
#[test]
fn catalog_create_publish_and_reopen_without_network() -> Test {
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut sub = d.client()?;
    sub.sub("services", StreamTopic::ServiceEvents, None)?;
    let service = enroll(&mut p, &server)?;
    assert!(
        matches!(sub.event("services",1)?,StreamPayload::ServiceChanged{event} if event.kind==ServiceChangeKind::Created && event.service.as_ref()==Some(&service))
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(
        d.client()?.query(Q::GetService {
            service_id: service.id.clone()
        })?,
        R::ServiceDetail { service }
    );
    assert!(matches!(server.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn public_ids_cannot_replace_host_deposit() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let draft = ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: "Private".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: "https://example.invalid".into(),
        local_no_key: false,
    };
    let prepared = prepare(&mut p, draft, None)?;
    let A::CredentialEnrollmentStarted { challenge } = p.cmd(C::BeginCredentialEnrollment {
        draft_id: prepared.draft_id.clone(),
    })?
    else {
        return Err("challenge".into());
    };
    assert_eq!(challenge.keychain_service, "dev.hexagon.daemon");
    let mut host = d.client()?;
    host.send(&serde_json::json!({"DepositCredential":{"receipt_id":challenge.credential_receipt_id,"binding_digest":vec![0;32]}}))?;
    host.0.write_all(&1u32.to_be_bytes())?;
    host.0.write_all(b"x")?;
    assert_eq!(host.read::<String>()?, "Rejected");
    assert_eq!(
        p.call(C::CreateService {
            command_id: next_id().into(),
            draft_id: prepared.draft_id,
            credential_receipt_id: Some(challenge.credential_receipt_id),
            enabled: true
        })?,
        Err(ErrorCode::Unauthorized)
    );
    d.stop()
}

#[test]
fn hot_registration_and_cold_chat_use_saved_endpoint() -> Test {
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = enroll(&mut p, &server)?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("hot route missing")?;
    assert_eq!(b.model_descriptors[0].id, "lab-chat");
    assert_eq!(b.brand_key.as_deref(), Some("neutral"));
    let session = live::configure(
        &mut p,
        &[serde_json::json!({"id":b.backend_id,"model":"lab-chat"})],
    )?;
    assert_eq!(
        p.call(C::DeleteService {
            command_id: next_id().into(),
            service_id: v.id,
            expected_rev: v.rev
        })?,
        Err(ErrorCode::Conflict)
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut events = d.client()?;
    events.sub("real", timeline(&session), None)?;
    assert!(server.accept().is_err());
    p.chat(&session, "Hello")?;
    let (mut io, headers) = request(&server)?;
    assert!(headers.starts_with("post /v1/chat/completions "));
    let n = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    let mut body = vec![0; n];
    io.read_exact(&mut body)?;
    let body: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(body["model"], "lab-chat");
    assert!(body.get("reasoning_effort").is_none());
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"local reply"}))?;
    live::done(&mut io)?;
    let turn = events.turn("real", 1)?;
    assert!(
        turn.iter()
            .any(|e| matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta=="local reply"))
    );
    assert!(matches!(
        turn.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn next_turn_selection_expires_and_rejects_unsupported_effort() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let session_id = p.direct()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let options = Q::ListAgentOptions {
        session_id: Some(session_id.clone()),
        bot_id: bot_id.clone(),
    };
    let R::AgentOptions { options: opts } = p.query(options.clone())? else {
        return Err("options".into());
    };
    let slot = &p.chains()?[0].slots[1];
    let select = |rev, effort| C::SelectTurnModel {
        session_id: session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: slot.backend_id.clone(),
        model_id: slot.model_id.clone(),
        effort,
        expected_rev: rev,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    };
    assert!(p.call(select(SafeU64::ZERO, None))?.is_err());
    assert!(
        p.call(select(opts.chain_rev, Some("high".into())))?
            .is_err()
    );
    let mut sub = d.client()?;
    sub.sub(
        "model",
        StreamTopic::ModelSelection {
            session_id: session_id.clone(),
        },
        None,
    )?;
    let A::TurnModelSelected {
        resolution,
        handoff: None,
    } = p.cmd(select(opts.chain_rev, None))?
    else {
        return Err("resolution".into());
    };
    assert_eq!(resolution.next_turn_backend_id, slot.backend_id);
    assert_ne!(resolution.saved_backend_id, slot.backend_id);
    assert!(
        matches!(sub.event("model",1)?,StreamPayload::ModelSelectionResolved{selection,..} if selection==resolution)
    );
    let mut events = d.client()?;
    events.sub("chat", timeline(&session_id), None)?;
    p.chat(&session_id, "one")?;
    let first = events.turn("chat", 1)?;
    assert!(
        matches!(first.first(),Some(StreamDeltaEvent::TurnStarted{backend_id,..}) if backend_id==&slot.backend_id)
    );
    p.chat(&session_id, "two")?;
    let second = events.turn("chat", first.len() as u64 + 1)?;
    assert!(
        matches!(second.first(),Some(StreamDeltaEvent::TurnStarted{backend_id,..}) if backend_id==&resolution.saved_backend_id)
    );
    d.stop()
}

use hex_daemon::transport::{Reply, Request};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Clone, Default)]
struct TestStore(
    Arc<Mutex<Vec<Uuid>>>,
    Arc<AtomicUsize>,
    Arc<AtomicBool>,
    Arc<AtomicUsize>,
);
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
impl hex_daemon::platform::SecretStore for TestStore {
    fn put(&self, key: Uuid, data: &[u8]) -> hex_daemon::Result<()> {
        self.1.fetch_add(1, SeqCst);
        if data != b"synthetic" {
            return Err(hex_daemon::Error::Denied);
        }
        self.0
            .lock()
            .map_err(|_| hex_daemon::Error::Denied)?
            .push(key);
        Ok(())
    }
    fn read(&self, _: Uuid) -> hex_daemon::Result<zeroize::Zeroizing<Vec<u8>>> {
        self.3.fetch_add(1, SeqCst);
        Err(hex_daemon::Error::Denied)
    }
    fn remove(&self, key: Uuid) -> hex_daemon::Result<()> {
        if self.2.load(SeqCst) {
            return Err(hex_daemon::Error::Denied);
        }
        self.0
            .lock()
            .map_err(|_| hex_daemon::Error::Denied)?
            .retain(|v| v != &key);
        Ok(())
    }
}
pub(super) struct VaultHost {
    path: PathBuf,
    server: std::thread::JoinHandle<hex_daemon::Result<()>>,
    store: TestStore,
}
impl VaultHost {
    pub(super) fn key_count(&self) -> Test<usize> {
        Ok(self.store.0.lock().map_err(|_| "poison")?.len())
    }
    fn retry_cleanup(&self, count: usize) -> Test {
        self.store.2.store(false, SeqCst);
        let start = std::time::Instant::now();
        while self.key_count()? != count && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(self.key_count()?, count);
        Ok(())
    }
    pub(super) fn start(home: &Path) -> Test<Self> {
        Self::restart(home, TestStore::default())
    }
    fn restart(home: &Path, store: TestStore) -> Test<Self> {
        let root = home.join(".hexagon/v2/run");
        std::fs::create_dir_all(root.parent().ok_or("parent")?)?;
        let path = root.join("daemon.sock");
        let backend = store.clone();
        let server = std::thread::spawn(move || {
            hex_daemon::transport::serve_with_store(&root, [42; 32], None, backend)
        });
        Ok(Self {
            path,
            server,
            store,
        })
    }
    pub(super) fn client(&self) -> Test<Peer> {
        Peer::connect(&self.path)
    }
    pub(super) fn stop(self) -> Test {
        let mut p = self.client()?;
        p.send(&Request::Shutdown)?;
        assert!(matches!(p.read()?, Reply::Ok));
        self.server.join().map_err(|_| "server")??;
        Ok(())
    }
}
fn seal(epoch: u64, id: Uuid, digest: [u8; 32], text: &[u8]) -> Test<Vec<u8>> {
    use ring::{aead::*, hkdf};
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(&[42; 32]);
    let context = [epoch.to_be_bytes().as_slice(), id.as_bytes(), &digest].concat();
    let info = [b"key".as_slice(), &context];
    let key = LessSafeKey::new(
        prk.expand(&info, &CHACHA20_POLY1305)
            .map_err(|_| "expand")?
            .into(),
    );
    let mut data = text.to_vec();
    let aad = [b"hex-deposit-v1".as_slice(), &context].concat();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key([7; 12]),
        Aad::from(aad),
        &mut data,
    )
    .map_err(|_| "seal")?;
    Ok([vec![7; 12], data].concat())
}
fn raw(p: &mut Peer, id: Uuid, digest: [u8; 32], data: &[u8]) -> Test<Reply> {
    p.send(&Request::DepositCredential {
        receipt_id: id,
        binding_digest: digest,
    })?;
    p.0.write_all(&(data.len() as u32).to_be_bytes())?;
    p.0.write_all(data)?;
    p.read()
}
pub(super) fn deposit(
    p: &mut Peer,
    receipt: &str,
    binding: &impl serde::Serialize,
) -> Test<String> {
    let id = Uuid::parse_str(receipt)?;
    let digest = *hex_core::sha256(&serde_json::to_vec(binding)?).as_bytes();
    let data = seal(p.epoch()?.get(), id, digest, b"synthetic")?;
    let Reply::CredentialDeposited {
        fingerprint_redacted,
    } = raw(p, id, digest, &data)?
    else {
        return Err("deposit".into());
    };
    Ok(fingerprint_redacted)
}
fn challenge(p: &mut Peer) -> Test<CredentialEnrollmentChallenge> {
    let draft = ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: "Private".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: "https://example.invalid".into(),
        local_no_key: false,
    };
    let id = prepare(p, draft, None)?.draft_id;
    let A::CredentialEnrollmentStarted { challenge } =
        p.cmd(C::BeginCredentialEnrollment { draft_id: id })?
    else {
        return Err("begin".into());
    };
    Ok(challenge)
}
#[test]
fn authenticated_deposit_is_one_shot_and_vault_id_is_private() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let c = challenge(&mut d.client()?)?;
    let fingerprint = deposit(&mut d.client()?, c.credential_receipt_id.as_str(), &c)?;
    assert!(fingerprint.starts_with("ref-") && fingerprint.len() == 16);
    let create = C::CreateService {
        command_id: next_id().into(),
        draft_id: c.draft_id.clone(),
        credential_receipt_id: Some(c.credential_receipt_id.clone()),
        enabled: true,
    };
    let A::ServiceSaved { service } = d.client()?.cmd(create.clone())? else {
        return Err("create".into());
    };
    let key = d.store.0.lock().map_err(|_| "vault")?[0];
    for id in [
        c.credential_receipt_id.as_str(),
        c.draft_id.as_str(),
        service.id.as_str(),
    ] {
        assert_ne!(id, key.to_string());
    }
    assert_eq!(
        service.key_state,
        ServiceKeyState::Stored {
            fingerprint_redacted: fingerprint
        }
    );
    assert!(deposit(&mut d.client()?, c.credential_receipt_id.as_str(), &c).is_err());
    assert!(d.client()?.call(create)?.is_err());
    d.client()?.cmd(C::DeleteService {
        command_id: next_id().into(),
        service_id: service.id,
        expected_rev: service.rev,
    })?;
    assert_eq!(d.key_count()?, 0);
    d.stop()
}
#[test]
fn damaged_envelopes_burn_only_the_matching_challenge() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let epoch = p.epoch()?.get();
    let other = challenge(&mut p)?;
    for n in 0..7 {
        let c = challenge(&mut p)?;
        let id = c.credential_receipt_id.as_str().parse()?;
        let mut hash = *hex_core::sha256(&serde_json::to_vec(&c)?).as_bytes();
        let mut data = seal(epoch, id, hash, b"synthetic")?;
        match n {
            0 => data[17] ^= 1,
            1 => data[..12].fill(0),
            2 => data.resize(4125, 0),
            3 => hash[5] ^= 1,
            4 => data = seal(epoch - 1, id, hash, b"synthetic")?,
            5 => data = seal(epoch, id, hash, b"bad\r\n")?,
            _ => data = seal(epoch, id, hash, &[255])?,
        }
        assert!(matches!(raw(&mut p, id, hash, &data)?, Reply::Rejected));
        assert!(deposit(&mut p, c.credential_receipt_id.as_str(), &c).is_err());
    }
    assert!(d.store.0.lock().map_err(|_| "vault")?.is_empty());
    assert_eq!(d.store.1.load(SeqCst), 0);
    deposit(&mut p, other.credential_receipt_id.as_str(), &other)?;
    assert_eq!(d.store.1.load(SeqCst), 1);
    d.stop()
}

#[test]
fn live_abort_imports_only_verified_context_and_switches_transport() -> Test {
    let h = home()?;
    let first = TcpListener::bind("127.0.0.1:0")?;
    let next = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&first)?, live::direct(&next)?];
    let d = live::boot(h.path(), serde_json::json!(list))?;
    let mut p = d.client()?;
    let id = live::configure(&mut p, &list)?;
    let chain = p.chains()?.remove(0);
    let bot = p.bots()?.remove(0).bot_id;
    let slot = &chain.slots[1];
    let mut sub = d.client()?;
    sub.sub("change", timeline(&id), None)?;
    p.chat(&id, "Verify changes")?;
    let mut old = live::accept(&first)?;
    live::headers(&mut old)?;
    live::delta(
        &mut old,
        serde_json::json!({"reasoning_content":"not transferable"}),
    )?;
    sub.event("change", 1)?;
    sub.event("change", 2)?;
    let A::TurnModelSelected {
        resolution,
        handoff: Some(handoff),
    } = p.cmd(C::SelectTurnModel {
        session_id: id,
        bot_id: bot,
        backend_id: slot.backend_id.clone(),
        model_id: slot.model_id.clone(),
        effort: None,
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?
    else {
        return Err("handoff".into());
    };
    assert_eq!(
        resolution.active_backend_id.as_ref(),
        Some(&slot.backend_id)
    );
    assert_eq!(handoff.goal_summary, "Verify changes");
    let (mut io, body) = live::accept_body(&next)?;
    assert!(!body.contains("not transferable"));
    assert!(body.contains("Verify changes"));
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"checked"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        sub.turn("change", 3)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn exact_host_evidence_applies_to_one_request_only() -> Test {
    use hex_agent::{Api, ConfirmedEffort, EffortLevel, EffortSupport};
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = enroll(&mut p, &server)?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("hot route missing")?;
    let id = live::configure(
        &mut p,
        &[serde_json::json!({"id":b.backend_id,"model":"lab-chat"})],
    )?;
    let bot = p.bots()?.remove(0).bot_id;
    let chain = p.chains()?.remove(0);
    let select = |effort: &str| C::SelectTurnModel {
        session_id: id.clone(),
        bot_id: bot.clone(),
        backend_id: b.backend_id.clone(),
        model_id: "lab-chat".into(),
        policy: MidTurnSwitchPolicy::NextTurnOnly,
        expected_rev: chain.updated_at_ms,
        effort: Some(effort.to_owned()),
    };
    assert_eq!(p.call(select("high"))?, Err(ErrorCode::ValidationFailed));
    d.stop()?;
    let proof = |rev| {
        hex_daemon::transport::HostServices::default().with_service_effort(
            v.id.clone(),
            rev,
            ConfirmedEffort {
                api: Api::OpenAiChat,
                model: "lab-chat".into(),
                support: EffortSupport::Levels(vec![EffortLevel::High]),
            },
        )
    };
    let run = h.path().join(".hexagon/v2/run");
    let mut stale = wave::Host::start(&run, proof(SafeU64::ZERO))?;
    assert_eq!(
        stale.client()?.call(select("high"))?,
        Err(ErrorCode::ValidationFailed)
    );
    stale.stop()?;
    let mut host = wave::Host::start(&run, proof(v.rev))?;
    let mut p = host.client()?;
    assert_eq!(p.call(select("low"))?, Err(ErrorCode::ValidationFailed));
    let A::TurnModelSelected { resolution, .. } = p.cmd(select("high"))? else {
        return Err("selection".into());
    };
    assert_eq!(resolution.next_turn_effort.as_deref(), Some("high"));
    let mut events = host.client()?;
    events.sub("audit", timeline(&id), None)?;
    let mut seq = 1;
    for expected in [Some("high"), None] {
        p.chat(&id, "verify")?;
        let (mut io, headers) = request(&server)?;
        let n = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .ok_or("length")?
            .parse()?;
        let mut body = vec![0; n];
        io.read_exact(&mut body)?;
        let json: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(json["reasoning_effort"].as_str(), expected);
        live::headers(&mut io)?;
        live::delta(&mut io, serde_json::json!({"content":"ok"}))?;
        events.event("audit", seq)?;
        events.event("audit", seq + 1)?;
        let R::AgentOptions { options } = p.query(Q::ListAgentOptions {
            session_id: Some(id.clone()),
            bot_id: bot.clone(),
        })?
        else {
            return Err("options".into());
        };
        let active = options.active_selection.ok_or("active")?;
        assert_eq!(active.active_effort.as_deref(), expected);
        assert_eq!(active.next_turn_effort, None);
        live::done(&mut io)?;
        let turn = events.turn("audit", seq + 2)?;
        seq += turn.len() as u64 + 2;
        assert!(matches!(
            turn.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    p.cmd(select("high"))?;
    refresh_catalog(&mut p, &server, &v.id, false)?;
    let R::AgentOptions { options } = p.query(Q::ListAgentOptions {
        session_id: Some(id.clone()),
        bot_id: bot.clone(),
    })?
    else {
        return Err("options".into());
    };
    assert!(options.active_selection.is_none());
    assert_eq!(p.call(select("high"))?, Err(ErrorCode::ValidationFailed));
    p.chat(&id, "verify catalog revision")?;
    let (mut io, body) = local_body(&server)?;
    assert!(body.contains("verify catalog revision"));
    assert!(!body.contains("reasoning_effort"));
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"ok"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        events.turn("audit", seq)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    host.stop()
}

#[test]
fn pinned_native_selection_encodes_verified_argv() -> Test {
    let h = tempfile::tempdir()?;
    std::fs::write(h.path().join("with-selection"), [])?;
    let (d, route) = live::native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut p = d.client()?;
    let id = live::configure(&mut p, &[route])?;
    let chain = p.chains()?.remove(0);
    let slot = &chain.slots[0];
    let bot = p.bots()?.remove(0).bot_id;
    let select = |level: &str| C::SelectTurnModel {
        session_id: id.clone(),
        bot_id: bot.clone(),
        backend_id: slot.backend_id.clone(),
        model_id: slot.model_id.clone(),
        effort: Some(level.into()),
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    };
    assert_eq!(p.call(select("medium"))?, Err(ErrorCode::ValidationFailed));
    p.cmd(select("high"))?;
    let mut sub = d.client()?;
    sub.sub("cli", timeline(&id), None)?;
    p.chat(&id, "Reply")?;
    assert!(matches!(
        sub.turn("cli", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let args = std::fs::read_to_string(h.path().join("selected-args"))?;
    assert!(args.contains("--model\nnative\n--config\nmodel_reasoning_effort=\"high\""));
    d.stop()
}

#[test]
fn seeded_deposit_bit_flips_never_reach_vault() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let epoch = p.epoch()?.get();
    let mut seed = 0x2300_31adu32;
    for _ in 0..32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let c = challenge(&mut p)?;
        let id = c.credential_receipt_id.as_str().parse()?;
        let hash = *hex_core::sha256(&serde_json::to_vec(&c)?).as_bytes();
        let mut data = seal(epoch, id, hash, b"synthetic")?;
        let index = seed as usize % data.len();
        data[index] ^= 1 << (seed >> 29);
        assert!(matches!(raw(&mut p, id, hash, &data)?, Reply::Rejected));
        assert!(deposit(&mut p, c.credential_receipt_id.as_str(), &c).is_err());
        assert_eq!(d.key_count()?, 0);
        assert_eq!(d.store.1.load(SeqCst), 0);
    }
    d.stop()
}

#[test]
fn ordinary_start_has_read_only_update_guidance_and_no_invented_windows() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let session = p.direct()?;
    let mut sub = d.client()?;
    sub.sub("usage", timeline(&session), None)?;
    let mut seq = 1;
    for prompt in ["/demo estimate", "/demo 429"] {
        p.chat(&session, prompt)?;
        seq += sub.turn("usage", seq)?.len() as u64;
        assert!(
            matches!(p.query(Q::GetQuotaWindows{backend_id:None})?,R::QuotaWindows{windows,observed_at_ms,..} if windows.is_empty() && observed_at_ms==SafeU64::ZERO)
        );
    }
    let R::BackendUpdateList { updates } = p.query(Q::CheckBackendUpdate { backend_id: None })?
    else {
        return Err("updates".into());
    };
    assert!(!updates.is_empty());
    for item in updates {
        assert!(item.latest_version.is_none());
        assert_eq!(
            p.call(C::PrepareBackendUpdate {
                backend_id: item.backend_id
            })?,
            Err(ErrorCode::Unauthorized)
        );
        assert!(
            item.reason
                .is_some_and(|s| !s.trim().is_empty() && !s.contains('/'))
        );
    }
    d.stop()
}

fn edit_service(
    p: &mut Peer,
    v: &ServiceView,
    draft: ServiceDraftInput,
) -> Test<PreparedServiceDraft> {
    let A::ServicePrepared { prepared } = p.cmd(C::PrepareService {
        draft,
        expected_rev: Some(v.rev),
        target_service_id: Some(v.id.clone()),
    })?
    else {
        return Err("edit".into());
    };
    Ok(prepared)
}
fn update_service(
    v: &ServiceView,
    draft: PreparedServiceDraft,
    receipt: Option<CredentialReceiptId>,
) -> C {
    C::UpdateService {
        command_id: next_id().into(),
        service_id: v.id.clone(),
        draft_id: draft.draft_id,
        expected_rev: v.rev,
        credential_receipt_id: receipt,
    }
}
#[test]
fn updates_are_bound_to_the_exact_service_and_rollback_preserves_authority() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let mut create = || -> Test<ServiceView> {
        let c = challenge(&mut p)?;
        deposit(&mut d.client()?, c.credential_receipt_id.as_str(), &c)?;
        let A::ServiceSaved { service } = p.cmd(C::CreateService {
            command_id: next_id().into(),
            draft_id: c.draft_id,
            credential_receipt_id: Some(c.credential_receipt_id),
            enabled: true,
        })?
        else {
            return Err("saved".into());
        };
        Ok(service)
    };
    let a = create()?;
    let b = create()?;
    let mut input = ServiceDraftInput {
        preset_id: None,
        brand_key: None,
        name: "Edited".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        base_url: "https://example.invalid".into(),
        local_no_key: false,
    };
    let draft = edit_service(&mut p, &a, input.clone())?;
    assert!(!draft.requires_credential_enrollment);
    assert!(p.call(update_service(&b, draft, None))?.is_err());
    let draft = edit_service(&mut p, &a, input.clone())?;
    let A::ServiceSaved { service } = p.cmd(update_service(&a, draft, None))? else {
        return Err("edit".into());
    };
    assert_eq!(service.name, "Edited");
    assert_eq!(service.key_state, a.key_state);
    assert_eq!(d.key_count()?, 2);
    assert!(edit_service(&mut p, &a, input.clone()).is_err());
    input.base_url = "https://other.invalid".into();
    let draft = edit_service(&mut p, &service, input.clone())?;
    assert!(draft.requires_credential_enrollment);
    assert_eq!(
        p.call(update_service(&service, draft, None))?,
        Err(ErrorCode::Unauthorized)
    );
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER reject_update BEFORE UPDATE ON services BEGIN SELECT RAISE(ABORT,'rollback'); END;")?;
    for fail in [true, false] {
        let draft = edit_service(&mut p, &service, input.clone())?;
        let A::CredentialEnrollmentStarted { challenge: c } =
            p.cmd(C::BeginCredentialEnrollment {
                draft_id: draft.draft_id.clone(),
            })?
        else {
            return Err("begin".into());
        };
        deposit(&mut d.client()?, c.credential_receipt_id.as_str(), &c)?;
        assert_eq!(d.key_count()?, 3);
        let result = p.call(update_service(
            &service,
            draft,
            Some(c.credential_receipt_id),
        ))?;
        assert_eq!(d.key_count()?, 2);
        if fail {
            assert_eq!(result, Err(ErrorCode::Internal));
            assert_eq!(
                p.query(Q::GetService {
                    service_id: service.id.clone()
                })?,
                R::ServiceDetail {
                    service: service.clone()
                }
            );
            db.execute_batch("DROP TRIGGER reject_update")?;
        } else {
            assert!(
                matches!(result,Ok(A::ServiceSaved{service:v}) if v.rev>service.rev && v.key_state!=service.key_state)
            );
        }
    }
    d.stop()
}

#[test]
fn ordinary_live_routes_support_disable_reenable_and_leave_429_unmeasured() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = enroll(&mut p, &server)?;
    let lookup = |p: &mut Peer| -> Test<Option<BackendId>> {
        let R::BackendList { backends } = p.query(Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        })?
        else {
            return Err("backends".into());
        };
        Ok(backends
            .into_iter()
            .find(|b| b.display_name == "Lab")
            .map(|b| b.backend_id))
    };
    let backend = lookup(&mut p)?.ok_or("route")?;
    let toggle = |rev, enabled| C::SetServiceEnabled {
        service_id: v.id.clone(),
        expected_rev: rev,
        enabled,
        command_id: next_id().into(),
    };
    let A::ServiceSaved { service: off } = p.cmd(toggle(v.rev, false))? else {
        return Err("disable".into());
    };
    assert_eq!(lookup(&mut p)?, None);
    assert_eq!(p.call(toggle(v.rev, true))?, Err(ErrorCode::Conflict));
    let A::ServiceSaved { service: on } = p.cmd(toggle(off.rev, true))? else {
        return Err("enable".into());
    };
    assert_eq!(lookup(&mut p)?.as_ref(), Some(&backend));
    let session = live::configure(
        &mut p,
        &[serde_json::json!({"id":backend,"model":"lab-chat"})],
    )?;
    let mut sub = d.client()?;
    sub.sub("real", timeline(&session), None)?;
    p.chat(&session, "test status")?;
    let (mut io, headers) = request(&server)?;
    let n = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    io.read_exact(&mut vec![0; n])?;
    assert_eq!(p.call(toggle(on.rev, false))?, Err(ErrorCode::Conflict));
    io.write_all(
        b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )?;
    drop(io);
    assert!(matches!(
        sub.turn("real", 1)?.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    let read = Q::GetQuotaWindows {
        backend_id: Some(backend),
    };
    assert!(matches!(p.query(read.clone())?,R::QuotaWindows{windows,..} if windows.is_empty()));
    seed_legacy(&h, &v.id, 2700)?;
    let R::QuotaWindows { windows, .. } = p.query(read)? else {
        return Err("windows".into());
    };
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].window_id, "legacy");
    assert!(windows[0].duration_s.is_none() && windows[0].reset_at_ms.is_none());
    d.stop()
}

#[test]
fn catalog_page_size_does_not_limit_saved_models_or_background_route() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let prepared = prepare(&mut p, local(&server)?, None)?;
    let fetch = |cursor| Q::FetchServiceModels {
        service_or_draft_id: prepared.draft_id.to_string(),
        cursor,
    };
    let worker = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut io, _) = request(&server).map_err(|_| std::io::Error::other("catalog request"))?;
        let rows = (0..33)
            .map(|n| serde_json::json!({"id":format!("model-{n:02}")}))
            .collect::<Vec<_>>();
        let body = serde_json::json!({"data":rows}).to_string();
        write!(
            io,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    });
    let R::ServiceModelPage { page: first } = p.query(fetch(None))? else {
        return Err("first".into());
    };
    worker.join().map_err(|_| "catalog")??;
    assert_eq!(first.models.len(), 32);
    let R::ServiceModelPage { page: last } = p.query(fetch(first.next_cursor))? else {
        return Err("last".into());
    };
    assert_eq!(last.models.len(), 1);
    let A::ServiceSaved { service } = p.cmd(C::CreateService {
        command_id: next_id().into(),
        draft_id: prepared.draft_id,
        credential_receipt_id: None,
        enabled: true,
    })?
    else {
        return Err("create".into());
    };
    assert_eq!(service.model_count, 33);
    let bind = |model_id| C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: Some(service.id.clone()),
        model_id: Some(model_id),
    };
    p.cmd(bind(last.models[0].id.clone()))?;
    assert!(p.call(bind("absent".into()))?.is_err());
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let R::ServiceDetail { service } = p.query(Q::GetService {
        service_id: service.id,
    })?
    else {
        return Err("get".into());
    };
    assert!(service.is_background_utility);
    assert_eq!(
        p.call(C::SetServiceEnabled {
            service_id: service.id,
            command_id: next_id().into(),
            expected_rev: service.rev,
            enabled: false
        })?,
        Err(ErrorCode::Conflict)
    );
    p.cmd(C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: None,
        model_id: None,
    })?;
    d.stop()
}
fn seed_legacy(h: &TempDir, id: &ServiceId, remaining: u16) -> Test {
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/telemetry.sqlite"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS subscription_samples(pool BLOB PRIMARY KEY, observed INTEGER NOT NULL, remaining INTEGER NOT NULL, reset INTEGER, hard_skip INTEGER NOT NULL)")?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    db.execute(
        "INSERT INTO subscription_samples VALUES(?,?,?,NULL,?)",
        rusqlite::params![Uuid::parse_str(id.as_str())?, at, remaining, remaining == 0],
    )?;
    Ok(())
}
#[path = "w3_services/review.rs"]
mod review;

#[path = "w3_services/minimal.rs"]
mod minimal;
