use super::*;
use crate::p2_b::{attest, digest};

fn minimal(id: &str, model: &str) -> C {
    C::TestService {
        mode: ServiceTestMode::MinimalGeneration,
        service_or_draft_id: id.into(),
        model_id: Some(model.into()),
    }
}

fn approve(p: &mut Peer, id: &str, rev: SafeU64, endpoint: &str) -> Test {
    let kind = "TestServiceMinimalGeneration";
    attest(
        p,
        kind,
        id,
        rev.get().to_string(),
        digest(&(
            id,
            rev,
            endpoint,
            ModelServiceProtocol::OpenAiChat,
            ServiceKeyState::LocalNoKey,
        ))?,
        digest(&(kind, id, "lab-chat"))?,
    )?;
    Ok(())
}

fn success(server: &TcpListener) -> Test<std::thread::JoinHandle<Result<(), String>>> {
    let listener = server.try_clone()?;
    Ok(std::thread::spawn(move || {
        let (mut io, body) = local_body(&listener).map_err(|e| e.to_string())?;
        let body: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        assert_eq!(body["model"], "lab-chat");
        assert_eq!(body["max_tokens"], 1);
        assert_eq!(body["messages"][0]["content"], "Say A");
        live::headers(&mut io).map_err(|e| e.to_string())?;
        io.write_all(b"data: {\"model\":\"lab-chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").map_err(|e|e.to_string())
    }))
}

#[test]
fn single_use_generation_bound_to_exact_committed_service() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let v = enroll(&mut p, &server)?;
    let id = v.id.as_str();
    let test = minimal(id, "lab-chat");
    assert_eq!(p.call(test.clone())?, Err(ErrorCode::Unauthorized));
    approve(&mut d.client()?, id, v.rev, &v.endpoint_display)?;
    assert!(approve(&mut p, id, v.rev, &v.endpoint_display).is_err());
    assert_eq!(p.call(minimal(id, "other"))?, Err(ErrorCode::Unauthorized));
    approve(&mut p, id, v.rev, &v.endpoint_display)?;
    assert_eq!(
        p.call(minimal(
            id,
            "lab-model-with-a-long-but-well-formed-identifier"
        ))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(p.call(test.clone())?, Err(ErrorCode::Unauthorized));
    assert!(server.accept().is_err());
    approve(&mut d.client()?, id, v.rev, &v.endpoint_display)?;
    let responder = success(&server)?;
    let A::ServiceTested { result } = p.cmd(test.clone())? else {
        return Err("probe result".into());
    };
    responder.join().map_err(|_| "generation")??;
    assert!(result.reachable && result.auth_ok);
    assert_eq!(result.http_status, Some(200));
    assert_eq!(p.call(test)?, Err(ErrorCode::Unauthorized));
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let get = Q::GetService {
        service_id: v.id.clone(),
    };
    let R::ServiceDetail { service } = p.query(get.clone())? else {
        return Err("service".into());
    };
    let ServiceTestState::Verified {
        checked_at_ms,
        latency_ms,
        model_id,
        verified_until_ms,
    } = service.test_state
    else {
        return Err("verified".into());
    };
    assert_eq!(model_id, "lab-chat");
    assert_eq!(latency_ms, result.elapsed_ms);
    assert_eq!(Some(verified_until_ms), result.verified_until_ms);
    assert!((1..=300_000).contains(&(verified_until_ms.get() - checked_at_ms.get())));
    p.cmd(C::SetServiceEnabled {
        command_id: next_id().into(),
        service_id: v.id,
        expected_rev: service.rev,
        enabled: false,
    })?;
    assert!(
        matches!(p.query(get)?,R::ServiceDetail{service} if service.test_state==ServiceTestState::Untested)
    );
    assert!(server.accept().is_err());
    d.stop()
}

#[test]
fn draft_success_does_not_grant_inference_after_save() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let draft = prepare(&mut p, local(&server)?, None)?;
    let id = draft.draft_id.as_str();
    approve(&mut d.client()?, id, 1.into(), &draft.endpoint_preview)?;
    let responder = success(&server)?;
    assert!(matches!(p.cmd(minimal(id,"lab-chat"))?,A::ServiceTested{result} if result.auth_ok));
    responder.join().map_err(|_| "generation")??;
    let A::ServiceSaved { service } = p.cmd(C::CreateService {
        command_id: next_id().into(),
        draft_id: draft.draft_id,
        credential_receipt_id: None,
        enabled: true,
    })?
    else {
        return Err("save".into());
    };
    assert_eq!(service.test_state, ServiceTestState::Untested);
    assert_eq!(service.model_count, 0);
    assert_eq!(
        p.call(minimal(service.id.as_str(), "lab-chat"))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(server.accept().is_err());
    d.stop()
}

#[test]
fn concurrent_revocation_prevents_late_generation_writeback() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let v = enroll(&mut p, &server)?;
    approve(&mut p, v.id.as_str(), v.rev, &v.endpoint_display)?;
    let mut second = d.client()?;
    let command = minimal(v.id.as_str(), "lab-chat");
    let request = std::thread::spawn(move || second.call(command).map_err(|e| e.to_string()));
    let (mut io, _) = local_body(&server)?;
    let ack = p.cmd(C::SetServiceEnabled {
        command_id: next_id().into(),
        service_id: v.id.clone(),
        expected_rev: v.rev,
        enabled: false,
    })?;
    live::headers(&mut io)?;
    io.write_all(b"data: {\"model\":\"lab-chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")?;
    drop(io);
    assert_eq!(
        request.join().map_err(|_| "join")??,
        Err(ErrorCode::Unauthorized)
    );
    let A::ServiceSaved { service } = ack else {
        return Err("disable".into());
    };
    assert_eq!(
        p.query(Q::GetService { service_id: v.id })?,
        R::ServiceDetail { service }
    );
    d.stop()
}

#[test]
fn unknown_paid_probe_is_blocked_before_vault_read_under_a_hard_limit() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let draft = challenge(&mut p)?;
    let fingerprint_redacted = deposit(&mut p, draft.credential_receipt_id.as_str(), &draft)?;
    let id = draft.draft_id.as_str();
    let command = minimal(id, "lab-chat");
    assert_eq!(p.call(command.clone())?, Err(ErrorCode::Unauthorized));
    assert_eq!(d.store.3.load(SeqCst), 0);
    p.cmd(C::UpdateAppSettings {
        patch: AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails {
                daily_hard_cap_micro_usd: Some(5.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    })?;
    let kind = "TestServiceMinimalGeneration";
    let resource = digest(&(
        id,
        draft.rev_binding,
        &draft.endpoint_preview,
        draft.protocol,
        ServiceKeyState::Stored {
            fingerprint_redacted,
        },
    ))?;
    attest(
        &mut p,
        kind,
        id,
        "1".into(),
        resource,
        digest(&(kind, id, "lab-chat"))?,
    )?;
    assert_eq!(p.call(command.clone())?, Err(ErrorCode::QuotaExhausted));
    assert_eq!(p.call(command)?, Err(ErrorCode::Unauthorized));
    assert_eq!(d.store.3.load(SeqCst), 0);
    d.stop()
}

#[test]
fn unknown_image_price_stops_before_vault_and_does_not_use_chat() -> Test {
    let h = home()?;
    let d = VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let draft = challenge(&mut p)?;
    deposit(&mut p, draft.credential_receipt_id.as_str(), &draft)?;
    let A::ServiceSaved { service } = p.cmd(C::CreateService {
        command_id: next_id().into(),
        draft_id: draft.draft_id,
        credential_receipt_id: Some(draft.credential_receipt_id),
        enabled: true,
    })?
    else {
        return Err("service".into());
    };
    let store = d.store.clone();
    d.stop()?;
    // Restore a saved image catalog without fetching or giving the fixture a readable key.
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let model = ModelDescriptor {
        id: "lab-image".into(),
        display_name: None,
        context_window: None,
        max_output_tokens: None,
        supports_tools: false,
        supports_vision: false,
        effort_spec: EffortSpec::Unknown,
    };
    db.execute(
        "INSERT INTO service_models VALUES(?,?,?)",
        rusqlite::params![
            service.id.as_str(),
            &model.id,
            serde_json::to_string(&model)?
        ],
    )?;
    drop(db);
    let d = VaultHost::restart(h.path(), store.clone())?;
    let mut p = d.client()?;
    p.cmd(C::SetImageGenerationRoute {
        command_id: next_id().into(),
        route: Some(ModelRoute {
            service_id: service.id,
            model_id: model.id,
        }),
    })?;
    p.cmd(C::UpdateAppSettings {
        patch: AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails {
                monthly_hard_cap_micro_usd: Some(1.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    })?;
    let bot_id = p.bots()?.remove(0).bot_id;
    assert_eq!(
        p.call(C::GenerateAvatar {
            command_id: next_id().into(),
            target: AvatarTarget::Bot { bot_id },
            prompt: None,
        })?,
        Err(ErrorCode::QuotaExhausted)
    );
    assert_eq!(store.3.load(SeqCst), 0);
    d.stop()
}

#[test]
fn unlisted_verified_model_routes_after_restart_without_invented_capabilities() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let draft = prepare(&mut p, local(&server)?, None)?;
    let A::ServiceSaved { service } = p.cmd(C::CreateService {
        command_id: next_id().into(),
        draft_id: draft.draft_id,
        credential_receipt_id: None,
        enabled: true,
    })?
    else {
        return Err("create".into());
    };
    assert_eq!(service.model_count, 0);
    let detail = Q::GetService {
        service_id: service.id.clone(),
    };
    let mut rev = service.rev;
    for _ in 0..2 {
        approve(&mut p, service.id.as_str(), rev, &service.endpoint_display)?;
        let responder = success(&server)?;
        let ack = p.cmd(minimal(service.id.as_str(), "lab-chat"))?;
        responder.join().map_err(|_| "generation")??;
        assert!(matches!(ack, A::ServiceTested { result } if result.auth_ok));
        let R::ServiceDetail { service: saved } = p.query(detail.clone())? else {
            return Err("detail".into());
        };
        assert_eq!(saved.model_count, 1);
        assert!(
            matches!(saved.test_state, ServiceTestState::Verified { model_id, .. }
            if model_id == "lab-chat")
        );
        rev = saved.rev;
    }
    let route = |p: &mut Peer| -> Test<BackendId> {
        let R::BackendList { backends } = p.query(Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        })?
        else {
            return Err("routes".into());
        };
        let mut matches = backends.iter().filter(|b| b.display_name == "Lab");
        let b = matches.next().ok_or("unlisted route missing")?;
        assert!(matches.next().is_none());
        assert_eq!(b.model_descriptors.len(), 1);
        let m = &b.model_descriptors[0];
        assert_eq!(m.id, "lab-chat");
        assert!(!m.supports_tools && !m.supports_vision);
        assert_eq!(m.effort_spec, EffortSpec::Unknown);
        assert_eq!((m.context_window, m.max_output_tokens), (None, None));
        Ok(b.backend_id.clone())
    };
    let backend = route(&mut p)?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(route(&mut p)?, backend);
    assert!(server.accept().is_err());
    let session = live::configure(
        &mut p,
        &[serde_json::json!({"id":backend,"model":"lab-chat"})],
    )?;
    let mut events = d.client()?;
    events.sub("verified", timeline(&session), None)?;
    p.chat(&session, "Continue")?;
    let (mut io, body) = local_body(&server)?;
    let request: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(request["model"], "lab-chat");
    assert!(request.get("reasoning_effort").is_none());
    live::headers(&mut io)?;
    live::delta(&mut io, serde_json::json!({"content":"Ready"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        events.turn("verified", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}
