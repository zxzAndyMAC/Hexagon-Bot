// The standalone target exercises real cold and hot upgrades. Only the macOS library
// test binary expands the host scenarios, beside B4b's confined synthetic Codex peer.
use hex_daemon::{
    store::Store,
    upgrade::{self, Observer, Window},
};
use std::sync::atomic::{AtomicBool, Ordering};

struct Migration(AtomicBool);
impl Observer for Migration {
    fn reached(&self, window: Window) -> hex_daemon::Result<()> {
        if window == Window::Prepared {
            self.0.store(true, Ordering::Release);
        }
        Ok(())
    }
}

macro_rules! tier1 {
    (schema) => {
        #[test]
        fn old_store_requires_trial_only_when_binding_table_is_missing() -> hex_daemon::Result<()> {
            let root = tempfile::tempdir_in("/tmp")?;
            let store = Store::open(root.path())?;
            store.actor().write(|db| {
                assert!(db.table_exists(None, "native_relay_bindings")?);
                db.execute_batch("DROP TABLE native_relay_bindings")?;
                Ok(())
            })?;
            drop(store);
            for missing in [true, false] {
                let trial = Migration(AtomicBool::new(false));
                let store = upgrade::open(root.path(), &trial)?;
                assert_eq!(trial.0.load(Ordering::Acquire), missing);
                store.actor().call(|db| {
                    let columns: String = db.query_row(
                        "SELECT group_concat(name) FROM pragma_table_info('native_relay_bindings')",
                        [],
                        |row| row.get(0),
                    )?;
                    assert_eq!(
                        columns,
                        "agent,service_id,expected_endpoint,expected_model,revoked,updated_at_ms"
                    );
                    Ok(())
                })?;
            }
            Ok(())
        }
    };
    (host) => {
        use super::{
            A, AppKey, Arc, C, CODEX, Client, ErrorKind, HostServices, Instant, Ipv4Addr, KEY,
            NativeProtocol, Path, PathBuf, Q, R, Request, SessionId, TcpListener, TcpStream, Test,
            TurnId, Uuid, WAIT, Write, command, directory, fs, load_session, query, relay_port,
            thread, upstream,
        };
        use crate::{
            Error,
            platform::{Agent, Protocol, SecretStore, probe_cache::InferenceTarget},
            transport::{RelayControl, Reply, UpdateRelease, relay_fixture},
        };
        use hex_protocol::{
            BackendInstallPathKind, BackendUpdateStatus, FallbackSlot, FallbackSlotHealth,
            ModelServiceProtocol,
            ServiceDraftInput, ServiceKeyState, ServiceTestState, ServiceView, SessionTarget,
            TimelineEntryKind, TurnState,
        };
        use std::{
            os::unix::fs::{MetadataExt, PermissionsExt},
            sync::{Mutex, OnceLock, atomic::AtomicUsize, mpsc},
            time::Duration,
        };

        const APP: [u8; 32] = [41; 32];
        const ENDPOINT: &str = "https://approved.invalid/v1/responses";

        #[derive(Clone, Default)]
        struct Synthetic {
            reads: Arc<AtomicUsize>,
            keys: Arc<Mutex<std::collections::HashSet<Uuid>>>,
        }

        impl SecretStore for Synthetic {
            fn put(&self, id: Uuid, _: &[u8]) -> crate::Result<()> {
                self.keys.lock().map_err(|_| Error::Stopped)?.insert(id);
                Ok(())
            }

            fn read(&self, id: Uuid) -> crate::Result<zeroize::Zeroizing<Vec<u8>>> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                if !self.keys.lock().map_err(|_| Error::Stopped)?.contains(&id) {
                    return Err(Error::Denied);
                }
                Ok(zeroize::Zeroizing::new(KEY.as_bytes().to_vec()))
            }

            fn remove(&self, id: Uuid) -> crate::Result<()> {
                self.keys.lock().map_err(|_| Error::Stopped)?.remove(&id);
                Ok(())
            }
        }

        // Seed only an enrolled, verified provider, using the settlement fixture's proof.
        fn service(run: &Path, key: Uuid) -> Test<ServiceView> {
            let store = Store::open(run)?;
            let now = crate::upgrade::now()?;
            let view = ServiceView {
                id: Uuid::now_v7().to_string().into(),
                rev: 1.into(),
                preset_id: None,
                brand_key: None,
                name: "Lab".into(),
                protocol: ModelServiceProtocol::OpenAiResponses,
                endpoint_display: ENDPOINT.into(),
                enabled: true,
                key_state: ServiceKeyState::Stored {
                    fingerprint_redacted: "ref-synthetic".into(),
                },
                test_state: ServiceTestState::Verified {
                    checked_at_ms: hex_protocol::SafeU64::new(now)?,
                    latency_ms: 1.into(),
                    model_id: "m".into(),
                    verified_until_ms: hex_protocol::SafeU64::new(now + 300_000)?,
                },
                model_count: 1,
                is_background_utility: false,
                is_image_generation: false,
            };
            let binding = digest(&(
                &view.id,
                view.rev,
                &view.endpoint_display,
                view.protocol,
                &view.key_state,
                Some(key),
                &view.test_state,
            ))?;
            let proof = serde_json::json!({"service":view.id,"binding":binding}).to_string();
            let body = serde_json::to_string(&view)?;
            let id = view.id.to_string();
            store.actor().write(move |db| {
                db.execute(
                    "INSERT INTO services VALUES(?,?,?)",
                    rusqlite::params![id, body, key.to_string()],
                )?;
                db.execute(
                    "INSERT INTO service_models VALUES(?,'m',?)",
                    [id.as_str(), r#"{"id":"m"}"#],
                )?;
                db.execute(
                    "INSERT INTO route_bindings VALUES(?,'m',?)",
                    [&id, &Uuid::now_v7().to_string()],
                )?;
                db.execute(
                    "INSERT INTO wire_records VALUES('Verification',?,?)",
                    [&id, &proof],
                )?;
                Ok(())
            })?;
            Ok(view)
        }

        fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
            Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
        }

        fn target() -> InferenceTarget {
            InferenceTarget {
                agent: Agent::Codex,
                backend: Uuid::now_v7().to_string(),
                model: "default".into(),
                session: Uuid::now_v7().to_string(),
                subject: Uuid::now_v7().to_string(),
                request: Uuid::now_v7().to_string(),
                protocol: NativeProtocol::CodexAppServer,
                mode: hex_core::SessionPermissionMode::ControlledApproval,
                binary: hex_core::sha256(CODEX.as_bytes()),
                installation: "pin".into(),
                root: (1, 2),
            }
        }

        struct Lab {
            _tmp: tempfile::TempDir,
            home: PathBuf,
            run: PathBuf,
            store: Synthetic,
            key: Uuid,
            up: TcpListener,
        }

        impl Lab {
            fn new() -> Test<Self> {
                let tmp = tempfile::tempdir_in("/tmp")?;
                let home = directory(&tmp.path().canonicalize()?, "home")?;
                directory(&directory(&home, ".local")?, "bin")?;
                directory(&home, "work")?;
                let data = directory(&directory(&home, ".hexagon")?, "v2")?;
                let run = directory(&data, "run")?;
                let store = Synthetic::default();
                let key = Uuid::now_v7();
                store.put(key, KEY.as_bytes())?;
                Ok(Self {
                    _tmp: tmp,
                    home,
                    run,
                    store,
                    key,
                    up: TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?,
                })
            }

            fn serve(
                &self,
                services: HostServices,
                exercise: impl FnOnce(&RelayControl, &mut Client, Held) -> Test,
            ) -> Test {
                let (send, ready) = mpsc::channel();
                let (hold, held) = mpsc::channel();
                let store = self.store.clone();
                let peer = relay_fixture::Peer {
                    key: self.key,
                    address: self.up.local_addr()?,
                    app: APP,
                    hold,
                };
                let services = services.with_home_dir(self.home.clone());
                let run = self.run.clone();
                let daemon = thread::spawn(move || {
                    relay_fixture::STORE.set(Some(Box::new(store)));
                    relay_fixture::UPSTREAM.set(Some(peer));
                    services.serve_with_relay_control(&run, APP, send)
                });
                let control = ready.recv_timeout(Duration::from_secs(10))?;
                let mut client = Client::connect(&self.run.join("daemon.sock"), &AppKey::new(APP))?;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    exercise(&control, &mut client, held)
                }));
                let shutdown = client.request(&Request::Shutdown);
                drop(client);
                daemon.join().map_err(|_| "host thread")??;
                assert!(matches!(shutdown?, Reply::Ok));
                assert!(control.revoke_binding(Agent::Codex).is_err());
                match outcome {
                    Ok(result) => result,
                    Err(payload) => std::panic::resume_unwind(payload),
                }
            }
        }

        type Held = mpsc::Receiver<(
            Arc<hex_agent::live::inference_relay::Relay>,
            crate::platform::probe_cache::InferenceLease,
        )>;

        #[test]
        fn explicit_only_exact_service_target_and_restart() -> Test {
            let lab = Lab::new()?;
            let view = service(&lab.run, lab.key)?;
            let t = target();
            lab.serve(HostServices::default(), |control, _, _| {
                assert!(control.authorize(&t).is_none());
                for agent in [Agent::Agy, Agent::Claude, Agent::Gemini] {
                    assert!(control.bind(agent, &view, "m").is_err());
                }
                assert!(control.bind(Agent::Codex, &view, "other").is_err());
                for change in 0..5 {
                    let mut stale = view.clone();
                    match change {
                        0 => stale.enabled = false,
                        1 => stale.key_state = ServiceKeyState::Missing,
                        2 => stale.endpoint_display = "https://other.invalid/v1/responses".into(),
                        3 => stale.endpoint_display = "http://approved.invalid/v1/responses".into(),
                        _ => stale.protocol = ModelServiceProtocol::AnthropicMessages,
                    }
                    assert!(control.bind(Agent::Codex, &stale, "m").is_err());
                    assert!(control.authorize(&t).is_none());
                }
                control.bind(Agent::Codex, &view, "m")?;
                let grant = control.authorize(&t).ok_or("missing approval")?;
                assert_eq!(grant.endpoint, ENDPOINT);
                assert_eq!(grant.model, "m");
                assert!(Instant::now() < grant.expires);
                assert!(grant.expires <= Instant::now() + Duration::from_secs(60));
                let mut exact = t.clone();
                exact.model = "m".into();
                assert!(control.authorize(&exact).is_some());
                for change in 0..14 {
                    let mut bad = t.clone();
                    match change {
                        0 => bad.agent = Agent::Claude,
                        1 => bad.agent = Agent::Agy,
                        2 => bad.protocol = NativeProtocol::LegacyCodex,
                        3 => bad.model = "other".into(),
                        4 => bad.backend = view.id.to_string(),
                        5 => bad.backend = grant.service_backend.clone(),
                        6 => bad.backend.clear(),
                        7 => bad.request.clear(),
                        8 => bad.installation.clear(),
                        9 => bad.session.clear(),
                        10 => bad.subject.clear(),
                        11 => bad.binary = hex_core::ContentDigest::from_bytes([0; 32]),
                        12 => bad.root.0 = 0,
                        _ => bad.root.1 = 0,
                    }
                    assert!(control.authorize(&bad).is_none());
                }
                // A busy writer must not delay or participate in authorization.
                let (started, busy) = mpsc::channel();
                let (release, resume) = mpsc::channel();
                let actor = control.actor()?;
                let writer = thread::spawn(move || actor.call(move |_| {
                    started.send(()).map_err(|_| Error::Stopped)?;
                    resume.recv_timeout(WAIT).map_err(|_| Error::Timeout)
                }));
                busy.recv_timeout(WAIT)?;
                let granted = control.authorize(&t);
                release.send(())?;
                writer.join().map_err(|_| "writer")??;
                assert!(granted.is_some());
                assert_eq!(lab.store.reads.load(Ordering::SeqCst), 0);
                Ok(())
            })?;
            lab.serve(HostServices::default(), |control, _, _| {
                let grant = control.authorize(&t).ok_or("binding lost on restart")?;
                control.revoke_binding(Agent::Codex)?;
                assert!(grant.revoked.is_cancelled());
                assert!(control.authorize(&t).is_none());
                Ok(())
            })?;
            lab.serve(HostServices::default(), |control, _, _| {
                assert!(control.authorize(&t).is_none());
                Ok(())
            })
        }

        #[test]
        fn failed_write_preserves_lease_and_concurrent_disable_cannot_restore_it() -> Test {
            let lab = Lab::new()?;
            let view = service(&lab.run, lab.key)?;
            let t = target();
            lab.serve(HostServices::default(), |control, client, _| {
                control.bind(Agent::Codex, &view, "m")?;
                let grant = control.authorize(&t).ok_or("missing grant")?;
                let actor = control.actor()?;
                actor.write(|db| {
                    db.execute_batch(
                        "CREATE TEMP TRIGGER reject_revoke BEFORE UPDATE ON native_relay_bindings
                         BEGIN SELECT RAISE(ABORT,'rollback'); END;",
                    )?;
                    Ok(())
                })?;
                assert!(control.revoke_binding(Agent::Codex).is_err());
                assert!(control.authorize(&t).is_some() && !grant.revoked.is_cancelled());
                actor.write(|db| {
                    db.execute_batch("DROP TRIGGER reject_revoke")?;
                    Ok(())
                })?;
                let start = Arc::new(std::sync::Barrier::new(2));
                let ready = start.clone();
                let issuer = RelayControl::clone(control);
                let reviewed = view.clone();
                let bind = thread::spawn(move || {
                    ready.wait();
                    issuer.bind(Agent::Codex, &reviewed, "m")
                });
                start.wait();
                invalidate(control, client, &view, Change::Disable)?;
                let result = bind.join().map_err(|_| "concurrent bind")?;
                assert!(matches!(result, Ok(()) | Err(Error::Stale)));
                assert!(grant.revoked.is_cancelled());
                let _ = command(client, C::SetServiceEnabled {
                    command_id: Uuid::now_v7().to_string().into(),
                    service_id: view.id.clone(),
                    expected_rev: 2.into(),
                    enabled: true,
                })?;
                assert!(control.bind(Agent::Codex, &view, "m").is_err());
                assert!(control.authorize(&t).is_none());
                actor.call(|db| {
                    let flag: i64 = db.query_row(
                        "SELECT revoked FROM native_relay_bindings WHERE agent='codex'",
                        [], |row| row.get(0),
                    )?;
                    assert_eq!(flag, 1);
                    Ok(())
                })?;
                Ok(())
            })
        }

        #[test]
        fn changed_persisted_endpoint_and_missing_proof_fail_closed_on_boot() -> Test {
            let lab = Lab::new()?;
            let view = service(&lab.run, lab.key)?;
            lab.serve(HostServices::default(), |control, _, _| {
                control.bind(Agent::Codex, &view, "m")?;
                assert!(control.authorize(&target()).is_some());
                Ok(())
            })?;
            for sql in [
                "UPDATE native_relay_bindings
                 SET expected_endpoint='https://other.invalid/v1/responses'",
                "UPDATE native_relay_bindings
                 SET expected_endpoint='https://approved.invalid/v1/responses';
                 DELETE FROM wire_records WHERE kind='Verification'",
            ] {
                Store::open(&lab.run)?.actor().write(move |db| {
                    db.execute_batch(sql)?;
                    Ok(())
                })?;
                lab.serve(HostServices::default(), |control, _, _| {
                    assert!(control.authorize(&target()).is_none());
                    Ok(())
                })?;
            }
            Ok(())
        }

        fn dispatch(client: &mut Client, root: &Path, approved: bool) -> Test<(SessionId, TurnId)> {
            let deadline = Instant::now() + Duration::from_secs(10);
            let backend = loop {
                let R::BackendList { backends } =
                    query(client, Q::ListBackends { kind_filter: None })?
                else {
                    return Err("backends".into());
                };
                if let Some(b) = backends.into_iter().find(|b| {
                    b.display_name == "codex"
                        && b.orthogonal.auth == hex_protocol::AuthState::Authenticated
                        && b.capabilities.streaming
                }) {
                    break b;
                }
                if Instant::now() >= deadline {
                    return Err("no authenticated fixture".into());
                }
                thread::yield_now();
            };
            assert!(!backend.capabilities.native_tools);
            let R::BotList { bots } = query(client, Q::ListBots)? else {
                return Err("bots".into());
            };
            let bot = bots.into_iter().next().ok_or("bot")?;
            command(
                client,
                C::UpsertFallbackChain {
                    chain_id: Some(bot.fallback_chain_id.clone()),
                    name: "Relay".into(),
                    shared: true,
                    slots: vec![FallbackSlot {
                        backend_id: backend.backend_id,
                        model_id: backend.available_models.first().ok_or("model")?.clone(),
                        effort: None,
                        permission_profile: None,
                        health: FallbackSlotHealth::Ready,
                    }],
                },
            )?;
            let A::BotSaved { bot } = command(
                client,
                C::UpsertBot {
                    bot_id: Some(bot.bot_id),
                    display_name: bot.display_name,
                    color_token: bot.color_token,
                    soul_markdown: bot.soul.markdown,
                    fallback_chain_id: bot.fallback_chain_id,
                    tool_permissions: hex_protocol::ToolPermissionProfile::StandardWorkspace,
                    default_workspace_id: bot.default_workspace_id,
                    capability_overrides: Some(bot.capability_overrides),
                    look_around: Some(bot.look_around),
                },
            )?
            else {
                return Err("configure bot".into());
            };
            let A::WorkspaceBound { scope } = command(
                client,
                C::BindWorkspacePath {
                    raw_path: root.to_str().ok_or("workspace")?.into(),
                },
            )?
            else {
                return Err("bind".into());
            };
            let A::SessionCreated { session } = command(
                client,
                C::CreateSession {
                    target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                    workspace: scope,
                    title: None,
                    is_instant: false,
                },
            )?
            else {
                return Err("session".into());
            };
            let id = session.session_id;
            command(
                client,
                C::SetSessionPermissionMode {
                    session_id: id.clone(),
                    mode: if approved {
                        hex_protocol::SessionPermissionMode::ControlledApproval
                    } else {
                        hex_protocol::SessionPermissionMode::ReadOnlyPlan
                    },
                    host_approval_receipt_id: None,
                },
            )?;
            let A::MessageAccepted {
                session_id,
                dispatched_turn_ids,
                ..
            } = command(
                client,
                C::SendMessage {
                    session_id: id.clone(),
                    text: "one turn".into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: None,
                    override_model_id: None,
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?
            else {
                return Err("send".into());
            };
            assert!(session_id == id);
            assert_eq!(dispatched_turn_ids.len(), 1);
            Ok((id, dispatched_turn_ids[0].clone()))
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Change {
            ReadOnly,
            Reply,
            Endpoint,
            Model,
            Credential,
            Disable,
            Delete,
            Revoke,
        }

        fn invalidate(
            control: &RelayControl,
            client: &mut Client,
            view: &ServiceView,
            change: Change,
        ) -> Test {
            let command_id = Uuid::now_v7().to_string().into();
            let service_id = view.id.clone();
            let expected_rev = view.rev;
            let request = match change {
                Change::Revoke => {
                    control.revoke_binding(Agent::Codex)?;
                    return Ok(());
                }
                Change::Disable => C::SetServiceEnabled {
                    command_id,
                    service_id,
                    expected_rev,
                    enabled: false,
                },
                Change::Delete => C::DeleteService {
                    command_id,
                    service_id,
                    expected_rev,
                },
                Change::Endpoint | Change::Credential | Change::Model => {
                    let base_url = if change == Change::Endpoint {
                        "https://changed.invalid/v1/responses"
                    } else {
                        ENDPOINT
                    };
                    let A::ServicePrepared { prepared } = command(
                        client,
                        C::PrepareService {
                            draft: ServiceDraftInput {
                                preset_id: None,
                                brand_key: None,
                                name: view.name.clone(),
                                protocol: view.protocol,
                                base_url: base_url.into(),
                                local_no_key: false,
                            },
                            expected_rev: Some(expected_rev),
                            target_service_id: Some(service_id.clone()),
                        },
                    )? else {
                        return Err("draft".into());
                    };
                    let draft_id = prepared.draft_id;
                    let credential_receipt_id = if change == Change::Model {
                        control.replace_draft_model(&draft_id)?;
                        None
                    } else {
                        let A::CredentialEnrollmentStarted { challenge } = command(
                            client,
                            C::BeginCredentialEnrollment {
                                draft_id: draft_id.clone(),
                            },
                        )? else {
                            return Err("enroll".into());
                        };
                        control.deposit(client, &challenge, &APP)?;
                        Some(challenge.credential_receipt_id)
                    };
                    C::UpdateService {
                        command_id,
                        service_id,
                        expected_rev,
                        draft_id,
                        credential_receipt_id,
                    }
                }
                _ => return Err("invalid change".into()),
            };
            match command(client, request)? {
                A::ServiceDeleted { service_id } => {
                    assert!(change == Change::Delete && service_id == view.id);
                }
                A::ServiceSaved { service } => {
                    assert_eq!(service.id, view.id);
                    assert!(service.rev > view.rev);
                    match change {
                        Change::Disable => assert!(!service.enabled),
                        Change::Model => {
                            control.actor()?.call(|db| {
                                let model: String = db.query_row(
                                    "SELECT model FROM service_models", [], |r| r.get(0),
                                )?;
                                assert_eq!(model, "replacement");
                                Ok(())
                            })?;
                        }
                        Change::Endpoint => assert_ne!(service.endpoint_display, ENDPOINT),
                        Change::Credential => {
                            assert_eq!(service.endpoint_display, ENDPOINT);
                            assert_ne!(service.key_state, view.key_state);
                        }
                        _ => return Err("unexpected update".into()),
                    }
                }
                _ => return Err("service change".into()),
            }
            Ok(())
        }

        fn roundtrip(change: Change) -> Test {
            let lab = Lab::new()?;
            let bin = lab.home.join(".local/bin/codex");
            fs::write(&bin, CODEX)?;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
            let view = service(&lab.run, lab.key)?;
            let approved = change != Change::ReadOnly;
            lab.serve(HostServices::default(), |control, client, held| {
                assert!(control.authorize(&target()).is_none());
                if approved {
                    control.bind(Agent::Codex, &view, "m")?;
                }
                let (id, turn) = dispatch(client, &lab.home.join("work"), approved)?;
                let until = Instant::now() + WAIT;
                lab.up.set_nonblocking(true)?;
                if approved {
                    let mut request = upstream(&lab.up)?;
                    let (relay, lease) = held.recv_timeout(WAIT)?;
                    assert!(lease.current() && !lease.revoked.is_cancelled());
                    assert!(lease.expires > until);
                    assert_eq!(lease.target.binary, hex_core::sha256(CODEX.as_bytes()));
                    assert_eq!(lease.target.session, id.to_string());
                    assert_eq!(lab.store.reads.load(Ordering::SeqCst), 1);
                    assert!(control.authorize(&lease.target).is_some());
                    if change == Change::Reply {
                        request.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                              Connection: close\r\n\r\ndata: {\"text\":\"hello\"}\n\n",
                        )?;
                    } else {
                        let snapshot = load_session(client, &id)?;
                        let [active] = snapshot.active_turns.as_slice() else {
                            return Err("expected a single active turn".into());
                        };
                        assert!(active.turn_id == turn && active.state == TurnState::Streaming);
                        let port = relay.active_port()?;
                        let mut ports = vec![];
                        for entry in fs::read_dir(&lab.run)? {
                            let entry = entry?;
                            if entry.file_name().as_encoded_bytes().starts_with(b"native-")
                                && entry.file_type()?.is_dir()
                            {
                                let file = entry.path().join(".codex/config.toml");
                                let config = fs::read_to_string(file)?;
                                assert!(!config.contains(KEY));
                                ports.push(relay_port(&config)?);
                            }
                        }
                        assert_eq!(ports, [port]);
                        let addr = (Ipv4Addr::LOCALHOST, port).into();
                        let witness = TcpStream::connect_timeout(&addr, WAIT)?;
                        for peer in [&request, &witness] {
                            peer.set_nonblocking(true)?;
                            assert!(matches!(
                                peer.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock
                            ));
                        }
                        invalidate(control, client, &view, change)?;
                        assert!(lease.revoked.is_cancelled() && !lease.current());
                        assert!(control.authorize(&lease.target).is_none());
                        for peer in [&request, &witness] {
                            peer.set_nonblocking(false)?;
                            let remaining = until.saturating_duration_since(Instant::now());
                            peer.set_read_timeout(Some(remaining))?;
                            assert_eq!(peer.peek(&mut [0])?, 0);
                        }
                        let remaining = until.saturating_duration_since(Instant::now());
                        assert!(matches!(
                            TcpStream::connect_timeout(&addr, remaining),
                            Err(e) if e.kind() == ErrorKind::ConnectionRefused
                        ));
                        assert!(Instant::now() < until && until < lease.expires);
                        assert!(matches!(
                            lab.up.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock
                        ));
                        let _ = load_session(client, &id)?;
                        control.actor()?.call(|db| {
                            let revoked: i64 = db.query_row(
                                "SELECT revoked FROM native_relay_bindings WHERE agent='codex'",
                                [],
                                |row| row.get(0),
                            )?;
                            assert_eq!(revoked, 1);
                            Ok(())
                        })?;
                        // The listener has already closed while this strong reference survives.
                        assert_eq!(relay.port(), port);
                        drop(relay);
                        return Ok(());
                    }
                } else {
                    assert_eq!(lab.store.reads.load(Ordering::SeqCst), 0);
                }
                loop {
                    let snapshot = load_session(client, &id)?;
                    if !snapshot.summary.is_running {
                        let reply = snapshot.entries.into_iter().find_map(|e| match e.kind {
                            TimelineEntryKind::AssistantMessage { text, turn_id, .. }
                                if turn_id == turn => Some(text),
                            _ => None,
                        });
                        let expected = if approved { "hello" } else { "baseline" };
                        assert_eq!(reply.as_deref(), Some(expected));
                        break;
                    }
                    if Instant::now() >= until {
                        return Err("unfinished synthetic turn".into());
                    }
                    thread::yield_now();
                }
                assert!(held.try_recv().is_err());
                assert!(matches!(lab.up.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
                Ok(())
            })?;
            if !matches!(change, Change::Reply | Change::ReadOnly) {
                lab.serve(HostServices::default(), |control, _, _| {
                    assert!(control.authorize(&target()).is_none());
                    Ok(())
                })?;
            }
            Ok(())
        }

        #[test]
        fn unbound_vault_allows_only_the_read_path() -> Test {
            roundtrip(Change::ReadOnly)
        }

        #[test]
        fn ordinary_host_explicit_binding_delivers_one_inference() -> Test {
            roundtrip(Change::Reply)
        }

        #[test]
        fn endpoint_update_stops_active_relay() -> Test {
            roundtrip(Change::Endpoint)
        }

        #[test]
        fn model_update_stops_active_relay() -> Test {
            roundtrip(Change::Model)
        }

        #[test]
        fn credential_update_stops_active_relay() -> Test {
            roundtrip(Change::Credential)
        }

        #[test]
        fn disable_stops_active_relay() -> Test {
            roundtrip(Change::Disable)
        }

        #[test]
        fn deletion_stops_active_relay() -> Test {
            roundtrip(Change::Delete)
        }

        #[test]
        fn explicit_revoke_stops_active_relay() -> Test {
            roundtrip(Change::Revoke)
        }

        #[test]
        fn rollback_reprobes_original_after_cached_missing() -> Test {
            let lab = Lab::new()?;
            let bin = lab.home.join(".local/bin/devin");
            let staged = lab.home.join("candidate");
            fs::copy("/usr/bin/true", &bin)?;
            fs::copy("/usr/bin/false", &staged)?;
            let inode = bin.metadata()?.ino();
            let original = hex_core::sha256(&fs::read(&bin)?);
            let candidate = hex_core::sha256(&fs::read(&staged)?);
            let control = Arc::new(OnceLock::<RelayControl>::new());
            let in_probe = control.clone();
            let reached = Arc::new(AtomicBool::new(false));
            let seen = reached.clone();
            let release = UpdateRelease::new(
                Agent::Devin,
                &lab.home,
                ("1.0.1", *original.as_bytes()),
                &staged,
                ("1.1.0", *candidate.as_bytes()),
                move |path| {
                    assert!(hex_core::sha256(&fs::read(path)?) == candidate);
                    in_probe.get().ok_or(Error::Invalid)?.cache_missing(Agent::Devin)?;
                    seen.store(true, Ordering::Release);
                    Ok(("1.1.0".into(), Protocol::Cli))
                },
            )?;
            lab.serve(HostServices::default().with_update(release), |host, client, _| {
                control.set(host.clone()).map_err(|_| "control already set")?;
                let check = |client: &mut Client| -> Test<hex_protocol::BackendUpdateInfo> {
                    let R::BackendUpdateList { updates } =
                        query(client, Q::CheckBackendUpdate { backend_id: None })?
                    else {
                        return Err("check".into());
                    };
                    updates.into_iter()
                        .find(|u| u.install_path_kind == BackendInstallPathKind::Managed)
                        .ok_or_else(|| "managed release missing".into())
                };
                let old = check(client)?;
                assert_eq!(old.status, BackendUpdateStatus::UpdateAvailable);
                let A::BackendUpdatePrepared { plan } = command(
                    client,
                    C::PrepareBackendUpdate { backend_id: old.backend_id.clone() },
                )? else {
                    return Err("update plan".into());
                };
                let resource_digest = digest(&(
                    &plan.plan_id,
                    &plan.backend_id,
                    &plan.expected_pin,
                    &plan.display_command,
                ))?;
                let decision_digest = digest(&(
                    &plan.plan_id,
                    &plan.backend_id,
                    &plan.expected_pin,
                    hex_core::sha256(plan.display_command.as_bytes()).to_hex(),
                ))?;
                let attest = Request::AttestHumanApproval {
                    kind: "BackendUpdateConfirm".into(),
                    target_id: plan.plan_id.to_string(),
                    expected_rev_or_pin: plan.expected_pin.to_string(),
                    resource_digest,
                    decision_digest,
                };
                let Reply::ApprovalAttested(receipt) = client.request(&attest)? else {
                    return Err("update attestation".into());
                };
                assert!(command(client, C::ConfirmBackendUpdate {
                    plan_id: plan.plan_id,
                    expected_pin: plan.expected_pin,
                    approval_receipt_id: receipt.to_string().into(),
                }).is_err());
                assert!(reached.load(Ordering::Acquire));
                assert_eq!(bin.metadata()?.ino(), inode);
                assert!(hex_core::sha256(&fs::read(&bin)?) == original);
                let restored = check(client)?;
                assert_eq!(restored.backend_id, old.backend_id);
                assert_eq!(restored.status, BackendUpdateStatus::UpdateAvailable);
                assert_eq!(restored.installed_version, old.installed_version);
                Ok(())
            })
        }
    };
}

tier1!(schema);
