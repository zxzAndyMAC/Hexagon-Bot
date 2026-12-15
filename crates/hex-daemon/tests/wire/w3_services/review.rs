use super::*;

fn create(c: &CredentialEnrollmentChallenge) -> C {
    C::CreateService {
        command_id: next_id().into(),
        draft_id: c.draft_id.clone(),
        credential_receipt_id: Some(c.credential_receipt_id.clone()),
        enabled: true,
    }
}
#[test]
fn wrong_draft_consumes_submitted_proof_only_within_its_host() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let a = challenge(&mut p)?;
    let b = challenge(&mut p)?;
    let other = challenge(&mut p)?;
    for c in [&a, &b, &other] {
        deposit(&mut p, c.credential_receipt_id.as_str(), c)?;
    }
    let mut wrong = create(&b);
    if let C::CreateService { draft_id, .. } = &mut wrong {
        *draft_id = a.draft_id;
    }
    assert_eq!(p.call(wrong)?, Err(ErrorCode::Unauthorized));
    assert_eq!(d.key_count()?, 1);
    assert_eq!(p.call(create(&b))?, Err(ErrorCode::Unauthorized));
    assert!(deposit(&mut p, b.credential_receipt_id.as_str(), &b).is_err());
    p.cmd(create(&other))?;
    d.stop()
}
#[test]
fn rollback_keeps_original_failure_and_key() -> Test {
    rotate_with_outage(true)
}
#[test]
fn committed_rotation_and_delete_survive_vault_cleanup_failure() -> Test {
    rotate_with_outage(false)
}
fn rotate_with_outage(abort: bool) -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let mut sub = d.client()?;
    sub.sub("rev", StreamTopic::ServiceEvents, None)?;
    let c = challenge(&mut p)?;
    deposit(&mut p, c.credential_receipt_id.as_str(), &c)?;
    let A::ServiceSaved { service: old } = p.cmd(create(&c))? else {
        return Err("create".into());
    };
    sub.event("rev", 1)?;
    let store = d.store.clone();
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let current = || -> Test<Uuid> {
        Ok(db
            .query_row("SELECT key_ref FROM services", [], |r| {
                r.get::<_, String>(0)
            })?
            .parse()?)
    };
    let original = current()?;
    db.execute_batch("CREATE TRIGGER abort_save BEFORE UPDATE ON services BEGIN SELECT RAISE(ABORT,'rollback'); END;")?;
    let mut rotate = || -> Test<Result<A, ErrorCode>> {
        let draft = edit_service(
            &mut p,
            &old,
            ServiceDraftInput {
                preset_id: None,
                brand_key: None,
                name: "Rotation".into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: "https://example.invalid".into(),
                local_no_key: false,
            },
        )?;
        let A::CredentialEnrollmentStarted { challenge: c } =
            p.cmd(C::BeginCredentialEnrollment {
                draft_id: draft.draft_id.clone(),
            })?
        else {
            return Err("begin".into());
        };
        deposit(&mut p, c.credential_receipt_id.as_str(), &c)?;
        store.2.store(true, SeqCst);
        p.call(update_service(&old, draft, Some(c.credential_receipt_id)))
    };
    if abort {
        assert_eq!(rotate()?, Err(ErrorCode::Internal));
        d.retry_cleanup(1)?;
        assert!(current()? == original && store.0.lock().map_err(|_| "vault")?.contains(&original));
    }
    db.execute_batch("DROP TRIGGER abort_save")?;
    let Ok(A::ServiceSaved { service: new }) = rotate()? else {
        return Err("lost committed rotation".into());
    };
    assert_eq!(new.rev.get(), old.rev.get() + 1);
    assert_ne!(new.key_state, old.key_state);
    assert!(
        matches!(sub.event("rev",2)?,StreamPayload::ServiceChanged{event} if event.service==Some(new.clone()))
    );
    d.retry_cleanup(1)?;
    let rotated = current()?;
    assert!(rotated != original && store.0.lock().map_err(|_| "vault")?.contains(&rotated));
    drop(db);
    d.stop()?;
    let d = VaultHost::restart(h.path(), store.clone())?;
    let mut p = d.client()?;
    assert_eq!(
        p.query(Q::GetService {
            service_id: new.id.clone()
        })?,
        R::ServiceDetail {
            service: new.clone()
        }
    );
    store.2.store(true, SeqCst);
    assert!(matches!(
        p.cmd(C::DeleteService {
            command_id: next_id().into(),
            service_id: new.id,
            expected_rev: new.rev
        })?,
        A::ServiceDeleted { .. }
    ));
    assert_eq!(
        p.query(Q::ListServices)?,
        R::ServiceList { services: vec![] }
    );
    d.retry_cleanup(0)?;
    d.stop()
}
#[test]
fn committed_disconnect_survives_vault_cleanup_failure() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let A::ConnectorAuthPrepared { plan } = p.cmd(C::PrepareConnectorAuth {
        connector_id: None,
        kind: ConnectorKind::GitHub,
        requested_scopes: vec!["repo:read".into()],
        workspace_hint: None,
    })?
    else {
        return Err("plan".into());
    };
    deposit(&mut p, &plan.challenge_id, &plan)?;
    let A::ConnectorAuthCompleted { connector } = p.cmd(C::CompleteConnectorAuth {
        command_id: next_id().into(),
        connector_id: plan.connector_id.clone(),
        challenge_id: plan.challenge_id.clone(),
        credential_receipt_id: Some(plan.challenge_id.into()),
    })?
    else {
        return Err("completion".into());
    };
    d.store.2.store(true, SeqCst);
    p.cmd(C::DisconnectConnector {
        connector_id: plan.connector_id.clone(),
        expected_rev: connector.rev,
    })?;
    assert!(
        matches!(p.query(Q::ListConnectors)?,R::ConnectorList{connectors} if connectors.iter().any(|c|c.id==plan.connector_id && c.status==ConnectorStatus::Disconnected))
    );
    d.retry_cleanup(0)?;
    d.stop()
}
fn backends(p: &mut Peer) -> Test<Vec<BackendId>> {
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("list".into());
    };
    Ok(backends
        .into_iter()
        .filter(|b| b.display_name == "Lab")
        .map(|b| b.backend_id)
        .collect())
}
#[test]
fn disabling_next_choice_leaves_an_authorized_slot_for_a_new_message() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let first = TcpListener::bind("127.0.0.1:0")?;
    let second = TcpListener::bind("127.0.0.1:0")?;
    first.set_nonblocking(true)?;
    second.set_nonblocking(true)?;
    enroll(&mut p, &first)?;
    let v = enroll(&mut p, &second)?;
    let ids = backends(&mut p)?;
    let session = live::configure(
        &mut p,
        &ids.iter()
            .map(|id| serde_json::json!({"id":id,"model":"lab-chat"}))
            .collect::<Vec<_>>(),
    )?;
    let bot = p.bots()?.remove(0).bot_id;
    let rev = p.chains()?.remove(0).updated_at_ms;
    p.cmd(C::SelectTurnModel {
        bot_id: bot.clone(),
        session_id: session.clone(),
        backend_id: ids[1].clone(),
        model_id: "lab-chat".into(),
        expected_rev: rev,
        effort: None,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    })?;
    p.cmd(C::SetServiceEnabled {
        service_id: v.id,
        expected_rev: v.rev,
        enabled: false,
        command_id: next_id().into(),
    })?;
    let R::AgentOptions { options } = p.query(Q::ListAgentOptions {
        bot_id: bot,
        session_id: Some(session.clone()),
    })?
    else {
        return Err("options".into());
    };
    assert!(options.active_selection.is_none());
    let mut sub = d.client()?;
    sub.sub("next", timeline(&session), None)?;
    p.chat(&session, "New request")?;
    let (mut io, headers) = request(&first)?;
    assert!(headers.starts_with("post /v1/chat/completions "));
    assert!(!headers.contains("fixture-only-canary"));
    let n = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    io.read_exact(&mut vec![0; n])?;
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"OK"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        sub.turn("next", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(second.accept().is_err());
    d.stop()
}
#[test]
fn changed_endpoint_has_no_inherited_quota_and_background_replay_has_no_effect() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let first = TcpListener::bind("127.0.0.1:0")?;
    let second = TcpListener::bind("127.0.0.1:0")?;
    first.set_nonblocking(true)?;
    second.set_nonblocking(true)?;
    let v = enroll(&mut p, &first)?;
    let get = Q::GetQuotaWindows {
        backend_id: Some(backends(&mut p)?.remove(0)),
    };
    seed_legacy(&h, &v.id, 2700)?;
    assert!(matches!(p.query(get.clone())?,R::QuotaWindows{windows,..} if windows.len()==1));
    let draft = edit_service(&mut p, &v, local(&second)?)?;
    let http = catalog(&second)?;
    p.query(Q::FetchServiceModels {
        service_or_draft_id: draft.draft_id.to_string(),
        cursor: None,
    })?;
    http.join().map_err(|_| "catalog")??;
    p.cmd(update_service(&v, draft, None))?;
    assert!(matches!(p.query(get.clone())?,R::QuotaWindows{windows,..} if windows.is_empty()));
    let cmd = C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: Some(v.id.clone()),
        model_id: Some("lab-chat".into()),
    };
    p.cmd(cmd.clone())?;
    let read = Q::GetService { service_id: v.id };
    let before = p.query(read.clone())?;
    d.stop()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    assert!(matches!(p.query(get)?,R::QuotaWindows{windows,..} if windows.is_empty()));
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Conflict));
    assert_eq!(p.query(read)?, before);
    d.stop()
}
#[test]
fn upgrade_only_missing_service_tables_preserves_existing_state_and_rolls_back_bad_shape() -> Test {
    use hex_daemon::store::Store;
    use std::{fs, os::unix::fs::PermissionsExt};
    for broken in [false, true] {
        let h = home()?;
        let run = h.path().join("run");
        fs::create_dir(&run)?;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        drop(Store::open(&run)?);
        let file = h.path().join("db/main.sqlite");
        let db = rusqlite::Connection::open(&file)?;
        db.execute_batch("INSERT INTO wire_records VALUES('Legacy','kept','{}'); DROP TABLE services; DROP TABLE service_models; DROP TABLE route_bindings; DROP TABLE background_utility_route;")?;
        if broken {
            db.execute_batch("CREATE TABLE services(old_column TEXT)")?;
        }
        drop(db);
        let prior = fs::read(&file)?;
        if broken {
            assert!(Store::open(&run).is_err());
            assert!(fs::read_to_string(run.join("upgrade-state.json"))?.contains("RolledBack"));
            assert!(prior == fs::read(&file)?);
        } else {
            for _ in 0..3 {
                drop(Store::open(&run)?);
                let db = rusqlite::Connection::open(&file)?;
                for name in [
                    "services",
                    "service_models",
                    "route_bindings",
                    "background_utility_route",
                ] {
                    assert!(db.table_exists(None, name)?);
                }
                assert_eq!(
                    db.query_row(
                        "SELECT body FROM wire_records WHERE kind='Legacy' AND id='kept'",
                        [],
                        |r| r.get::<_, String>(0)
                    )?,
                    "{}"
                );
            }
        }
        assert_eq!(fs::read_dir(h.path().join("snapshots"))?.count(), 1);
    }
    Ok(())
}

#[test]
fn published_loopback_route_survives_retired_remote_key_outage() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let c = challenge(&mut p)?;
    deposit(&mut p, c.credential_receipt_id.as_str(), &c)?;
    let A::ServiceSaved { service: old } = p.cmd(create(&c))? else {
        return Err("create".into());
    };
    assert!(backends(&mut p)?.is_empty());
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let draft = edit_service(&mut p, &old, local(&server)?)?;
    let http = catalog(&server)?;
    p.query(Q::FetchServiceModels {
        service_or_draft_id: draft.draft_id.to_string(),
        cursor: None,
    })?;
    http.join().map_err(|_| "catalog")??;
    d.store.2.store(true, SeqCst);
    let A::ServiceSaved { service: v } = p.cmd(update_service(&old, draft, None))? else {
        return Err("ack".into());
    };
    assert_eq!(v.key_state, ServiceKeyState::LocalNoKey);
    let id = backends(&mut p)?.remove(0);
    let session = live::configure(&mut p, &[serde_json::json!({"id":id,"model":"lab-chat"})])?;
    let mut sub = d.client()?;
    sub.sub("hot", timeline(&session), None)?;
    p.chat(&session, "approved loopback")?;
    let (mut io, headers) = request(&server)?;
    assert!(headers.starts_with("post /v1/chat/completions "));
    assert!(!headers.contains("authorization:"));
    let n = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    io.read_exact(&mut vec![0; n])?;
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"OK"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        sub.turn("hot", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.retry_cleanup(0)?;
    d.stop()?;
    let d = VaultHost::start(h.path())?;
    assert_eq!(backends(&mut d.client()?)?, vec![id]);
    assert!(server.accept().is_err());
    d.stop()
}
#[test]
fn unsupported_probe_and_protocol_refuse_before_io() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let c = challenge(&mut p)?;
    assert_eq!(
        p.call(C::TestService {
            service_or_draft_id: c.draft_id.to_string(),
            mode: ServiceTestMode::MinimalGeneration,
            model_id: None
        })?,
        Err(ErrorCode::Unsupported)
    );
    let mut draft = local(&TcpListener::bind("127.0.0.1:0")?)?;
    draft.protocol = ModelServiceProtocol::GeminiNative;
    assert_eq!(
        p.call(C::PrepareService {
            draft,
            target_service_id: None,
            expected_rev: None
        })?,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(d.store.1.load(SeqCst), 0);
    d.stop()
}

#[test]
fn old_catalog_and_stored_reference_grant_no_inference_or_cached_readiness() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let c = challenge(&mut p)?;
    deposit(&mut p, c.credential_receipt_id.as_str(), &c)?;
    let A::ServiceSaved { mut service } = p.cmd(create(&c))? else {
        return Err("create".into());
    };
    let store = d.store.clone();
    d.stop()?;
    // Restore a legacy catalog observation without ever contacting that endpoint.
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    service.model_count = 1;
    service.test_state = ServiceTestState::Reachable {
        checked_at_ms: 1.into(),
        latency_ms: 1.into(),
        model_count: 1,
    };
    db.execute(
        "UPDATE services SET body=?",
        [serde_json::to_string(&service)?],
    )?;
    let model = ModelDescriptor {
        id: "catalog".into(),
        display_name: None,
        context_window: None,
        max_output_tokens: None,
        supports_tools: false,
        supports_vision: false,
        effort_spec: EffortSpec::Unknown,
    };
    let id = BackendId::new(next_id());
    db.execute(
        "INSERT INTO service_models VALUES(?,?,?)",
        rusqlite::params![
            service.id.as_str(),
            model.id,
            serde_json::to_string(&model)?
        ],
    )?;
    db.execute(
        "INSERT INTO route_bindings VALUES(?,?,?)",
        [service.id.as_str(), &model.id, id.as_str()],
    )?;
    drop(db);
    let d = VaultHost::restart(h.path(), store.clone())?;
    let mut p = d.client()?;
    let R::BackendList { backends } = p.query(Q::ListBackends { kind_filter: None })? else {
        return Err("scan".into());
    };
    let b = backends
        .iter()
        .find(|b| b.backend_id == id)
        .ok_or("missing")?;
    assert_eq!(b.orthogonal.auth, AuthState::Unknown);
    assert_eq!(b.ui_status.primary, BackendUiPrimaryState::Unauthenticated);
    let mut sub = d.client()?;
    sub.sub("cached", StreamTopic::BackendStatus, None)?;
    let mut found = false;
    for n in 1..=backends.len() {
        if let StreamPayload::BackendUpdated { backend } = sub.event("cached", n as u64)?
            && backend.backend_id == id
        {
            assert_eq!(backend.orthogonal.auth, AuthState::Unknown);
            assert_eq!(
                backend.ui_status.primary,
                BackendUiPrimaryState::Unauthenticated
            );
            found = true;
        }
    }
    assert!(found);
    assert_eq!(store.3.load(SeqCst), 0);
    d.stop()
}
fn observed_state(p: &mut Peer, sub: &mut Peer, expected: AuthState) -> Test {
    let R::BackendList { backends } = p.query(Q::ListBackends { kind_filter: None })? else {
        return Err("scan".into());
    };
    let v = backends
        .iter()
        .find(|v| v.display_name == "Lab")
        .ok_or("route")?;
    assert_eq!(v.orthogonal.auth, expected);
    assert_eq!(
        v.ui_status.primary == BackendUiPrimaryState::Ready,
        expected == AuthState::NotRequired
    );
    sub.sub("live", StreamTopic::BackendStatus, None)?;
    for n in 1..=backends.len() {
        if let StreamPayload::BackendUpdated { backend } = sub.event("live", n as u64)?
            && backend.backend_id == v.backend_id
        {
            assert_eq!(backend.orthogonal.auth, expected);
            return Ok(());
        }
    }
    Err("status".into())
}
#[test]
fn local_readiness_requires_terminal_evidence_and_expires_on_failure_revision_or_restart() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut v = enroll(&mut p, &server)?;
    let backend = backends(&mut p)?.remove(0);
    let session = live::configure(
        &mut p,
        &[serde_json::json!({"id":backend,"model":"lab-chat"})],
    )?;
    let mut sub = d.client()?;
    sub.sub("events", timeline(&session), None)?;
    let mut seq = 1;
    for phase in 0..4 {
        observed_state(
            &mut p,
            &mut d.client()?,
            if phase == 1 {
                AuthState::NotRequired
            } else {
                AuthState::Unknown
            },
        )?;
        assert!(server.accept().is_err());
        p.chat(&session, "Only one connection")?;
        let (mut io, headers) = request(&server)?;
        assert!(headers.starts_with("post /v1/chat/completions "));
        assert!(!headers.contains("authorization:"));
        let n = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .ok_or("length")?
            .parse()?;
        io.read_exact(&mut vec![0; n])?;
        if phase == 1 {
            io.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
        } else {
            live::headers(&mut io)?;
            live::delta(&mut io, serde_json::json!({"content":"OK"}))?;
            observed_state(&mut p, &mut d.client()?, AuthState::Unknown)?;
            live::done(&mut io)?;
        }
        drop(io);
        let events = sub.turn("events", seq)?;
        seq += events.len() as u64;
        assert_eq!(
            matches!(events.last(), Some(StreamDeltaEvent::TurnCompleted { .. })),
            phase != 1
        );
        observed_state(
            &mut p,
            &mut d.client()?,
            if phase == 1 {
                AuthState::Unknown
            } else {
                AuthState::NotRequired
            },
        )?;
        if phase == 2 {
            let draft = edit_service(&mut p, &v, local(&server)?)?;
            let A::ServiceSaved { service } = p.cmd(update_service(&v, draft, None))? else {
                return Err("update".into());
            };
            v = service;
        }
    }
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    observed_state(&mut d.client()?, &mut d.client()?, AuthState::Unknown)?;
    assert!(server.accept().is_err());
    d.stop()
}

#[test]
fn mismatched_enrollment_kind_is_spent_without_touching_other_grants() -> Test {
    for (wrong_connector, unknown) in [(true, false), (false, false), (true, true), (false, true)] {
        let h = home()?;
        let d = VaultHost::start(h.path())?;
        let mut p = d.client()?;
        let untouched = challenge(&mut p)?;
        let service = challenge(&mut p)?;
        for c in [&untouched, &service] {
            deposit(&mut p, c.credential_receipt_id.as_str(), c)?;
        }
        let A::ConnectorAuthPrepared { plan } = p.cmd(C::PrepareConnectorAuth {
            connector_id: None,
            kind: ConnectorKind::GitHub,
            requested_scopes: vec!["repo:read".into()],
            workspace_hint: None,
        })?
        else {
            return Err("plan".into());
        };
        deposit(&mut p, &plan.challenge_id, &plan)?;
        let connector = |receipt| C::CompleteConnectorAuth {
            command_id: next_id().into(),
            connector_id: plan.connector_id.clone(),
            challenge_id: plan.challenge_id.clone(),
            credential_receipt_id: Some(receipt),
        };
        if wrong_connector {
            let mut wrong = connector(service.credential_receipt_id.clone());
            if unknown && let C::CompleteConnectorAuth { connector_id, .. } = &mut wrong {
                *connector_id = next_id().into();
            }
            assert_eq!(p.call(wrong)?, Err(ErrorCode::Unauthorized));
            assert_eq!(d.key_count()?, 2);
            assert_eq!(p.call(create(&service))?, Err(ErrorCode::Unauthorized));
            p.cmd(connector(plan.challenge_id.clone().into()))?;
        } else {
            let mut wrong = create(&service);
            if let C::CreateService {
                credential_receipt_id,
                ..
            } = &mut wrong
            {
                *credential_receipt_id = Some(plan.challenge_id.clone().into());
            }
            if unknown && let C::CreateService { draft_id, .. } = &mut wrong {
                *draft_id = next_id().into();
            }
            assert_eq!(p.call(wrong)?, Err(ErrorCode::Unauthorized));
            assert_eq!(d.key_count()?, 2);
            assert_eq!(
                p.call(connector(plan.challenge_id.clone().into()))?,
                Err(ErrorCode::Unauthorized)
            );
            p.cmd(create(&service))?;
        }
        p.cmd(create(&untouched))?;
        assert_eq!(d.key_count()?, 2);
        d.stop()?;
    }
    Ok(())
}

fn assert_model_windows(p: &mut Peer, shared: bool) -> Test<BackendId> {
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("list".into());
    };
    let mut beta = None;
    let mut seen = 0;
    for b in backends.iter().filter(|b| b.display_name == "Lab") {
        let other = b.model_descriptors[0].id == "beta";
        let bound = !other || shared;
        if other {
            beta = Some(b.backend_id.clone());
        }
        let R::QuotaWindows { windows, .. } = p.query(Q::GetQuotaWindows {
            backend_id: Some(b.backend_id.clone()),
        })?
        else {
            return Err("quota".into());
        };
        assert_eq!(
            windows.len(),
            usize::from(bound),
            "{}",
            b.model_descriptors[0].id
        );
        assert_eq!(
            b.quota.as_ref().is_some_and(
                |q| q.authoritative && matches!(q.status, QuotaStatus::Exhausted { .. })
            ),
            bound
        );
        seen += 1;
    }
    assert_eq!(seen, 2);
    beta.ok_or("beta".into())
}
#[test]
fn catalog_growth_cannot_extend_the_billing_model_set() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = enroll(&mut p, &server)?;
    seed_legacy(&h, &v.id, 0)?;
    refresh_catalog(&mut p, &server, &v.id, true)?;
    let first = assert_model_windows(&mut p, false)?;
    refresh_catalog(&mut p, &server, &v.id, false)?;
    refresh_catalog(&mut p, &server, &v.id, true)?;
    assert_ne!(first, assert_model_windows(&mut p, false)?);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let R::ServiceDetail { service } = p.query(Q::GetService {
        service_id: v.id.clone(),
    })?
    else {
        return Err("detail".into());
    };
    let beta = assert_model_windows(&mut p, false)?;
    let id = live::configure(&mut p, &[serde_json::json!({"id":beta,"model":"beta"})])?;
    let mut sub = d.client()?;
    sub.sub("beta", timeline(&id), None)?;
    p.chat(&id, "beta")?;
    let (mut io, body) = local_body(&server)?;
    assert!(body.contains("beta"));
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"ok"}))?;
    live::done(&mut io)?;
    let events = sub.turn("beta", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()?;
    for rev in [v.rev, service.rev] {
        let host = hex_daemon::transport::HostServices::default().with_service_pool(
            v.id.clone(),
            rev,
            "beta".into(),
            Uuid::parse_str(v.id.as_str())?,
        )?;
        let mut d = wave::Host::start(&h.path().join(".hexagon/v2/run"), host)?;
        assert_model_windows(&mut d.client()?, rev == service.rev)?;
        if rev == service.rev {
            let mut sub = d.client()?;
            sub.sub(
                "blocked",
                timeline(&id),
                Some(SafeU64::from_u32(events.len() as u32)),
            )?;
            let mut p = d.client()?;
            p.chat(&id, "hard stop")?;
            assert!(matches!(
                sub.turn("blocked", events.len() as u64 + 1)?.last(),
                Some(StreamDeltaEvent::TurnFailed { .. })
            ));
            assert!(server.accept().is_err());
        }
        d.stop()?;
    }
    Ok(())
}

#[test]
fn lost_effort_proof_only_invalidates_its_own_session() -> Test {
    use hex_agent::{Api, ConfirmedEffort, EffortLevel, EffortSupport};
    for restart in [false, true] {
        let h = home()?;
        let d = Daemon::launch(h.path(), false)?;
        let mut p = d.client()?;
        let first = TcpListener::bind("127.0.0.1:0")?;
        let second = TcpListener::bind("127.0.0.1:0")?;
        first.set_nonblocking(true)?;
        second.set_nonblocking(true)?;
        enroll(&mut p, &first)?;
        let v = enroll(&mut p, &second)?;
        let ids = backends(&mut p)?;
        let a = live::configure(
            &mut p,
            &ids.iter()
                .map(|id| serde_json::json!({"id":id,"model":"lab-chat"}))
                .collect::<Vec<_>>(),
        )?;
        let b = p.direct()?;
        let bot = p.bots()?.remove(0).bot_id;
        let rev = p.chains()?.remove(0).updated_at_ms;
        d.stop()?;
        let run = h.path().join(".hexagon/v2/run");
        let mut host = wave::Host::start(
            &run,
            hex_daemon::transport::HostServices::default().with_service_effort(
                v.id.clone(),
                v.rev,
                ConfirmedEffort {
                    api: Api::OpenAiChat,
                    model: "lab-chat".into(),
                    support: EffortSupport::Levels(vec![EffortLevel::High]),
                },
            ),
        )?;
        let mut p = host.client()?;
        for (s, effort) in [(&a, Some("high".into())), (&b, None)] {
            p.cmd(C::SelectTurnModel {
                session_id: s.clone(),
                bot_id: bot.clone(),
                backend_id: ids[1].clone(),
                model_id: "lab-chat".into(),
                effort,
                policy: MidTurnSwitchPolicy::NextTurnOnly,
                expected_rev: rev,
            })?;
        }
        let selection = |p: &mut Peer, s: &SessionId| -> Test<Option<ResolvedModelSelection>> {
            let R::AgentOptions { options } = p.query(Q::ListAgentOptions {
                session_id: Some(s.clone()),
                bot_id: bot.clone(),
            })?
            else {
                return Err("options".into());
            };
            Ok(options.active_selection)
        };
        let saved = selection(&mut p, &b)?.ok_or("default")?;
        assert_eq!(saved.next_turn_backend_id, ids[1]);
        assert_eq!(
            selection(&mut p, &a)?
                .ok_or("high")?
                .next_turn_effort
                .as_deref(),
            Some("high")
        );
        if restart {
            host.stop()?;
            host = wave::Host::start(&run, Default::default())?;
            p = host.client()?;
        } else {
            refresh_catalog(&mut p, &second, &v.id, false)?;
        }
        assert_eq!(selection(&mut p, &a)?, None);
        assert_eq!(selection(&mut p, &b)?.as_ref(), Some(&saved));
        let mut snap = host.client()?;
        snap.sub(
            "kept",
            StreamTopic::ModelSelection {
                session_id: b.clone(),
            },
            None,
        )?;
        assert!(
            matches!(snap.event("kept",1)?,StreamPayload::ModelSelectionResolved{selection,..} if *selection==saved)
        );
        for (s, listener) in [(&b, &second), (&a, &first)] {
            let mut sub = host.client()?;
            sub.sub("msg", timeline(s), None)?;
            p.chat(s, "send")?;
            let (mut io, body) = local_body(listener)?;
            assert!(!body.contains("reasoning_effort"));
            live::headers(&mut io)?;
            live::delta(&mut io, serde_json::json!({"content":"ok"}))?;
            live::done(&mut io)?;
            assert!(matches!(
                sub.turn("msg", 1)?.last(),
                Some(StreamDeltaEvent::TurnCompleted { .. })
            ));
        }
        host.stop()?;
    }
    Ok(())
}
