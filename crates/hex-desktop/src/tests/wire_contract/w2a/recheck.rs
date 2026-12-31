use super::*;
use stream::Pipe;

fn probes() -> [(Lane, ClientFrame); 2] {
    [
        (
            Lane::Query,
            ClientFrame::Query {
                request_id: "q".into(),
                query: Q::FetchServiceModels {
                    service_or_draft_id: "s".into(),
                    cursor: None,
                },
            },
        ),
        (
            Lane::Command,
            ClientFrame::Command {
                request_id: "c".into(),
                command: C::TestService {
                    service_or_draft_id: "s".into(),
                    mode: ServiceTestMode::Catalog,
                    model_id: None,
                },
            },
        ),
    ]
}

#[tokio::test]
async fn probe_deadline_includes_another_callers_cold_launch() -> Test {
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    let exe = root.join("hex-daemon");
    fs::write(&exe, b"#!/bin/sh\nexec /bin/sleep 10\n")?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let host = Arc::new(Host::new(root, exe));
    let d = Desktop::new(host.clone(), Shortcut::default());
    // Suspend the first launch at its first await while it owns Host::managed.
    // The two waiters cannot acquire it until the pinned future is dropped.
    let mut leader = std::pin::pin!(host.peer());
    tokio::select! {
        biased;
        _ = &mut leader => return Err("cold launch did not suspend".into()),
        _ = std::future::ready(()) => {}
    }
    let started = Instant::now() - bridge::PROBE_LIMIT + Duration::from_millis(200);
    let [(q, query), (c, command)] = probes();
    let result = timeout(Duration::from_millis(700), async {
        tokio::join!(
            d.request_on(started, d.page(), q, query),
            d.request_on(started, d.page(), c, command)
        )
    })
    .await;
    assert_eq!(
        result.map_err(|_| "waiters exceeded the shared deadline")?,
        (Err(unavailable()), Err(unavailable()))
    );
    assert_eq!(d.execution.available_permits(), 3);
    let _full = d.execution.try_acquire_many(3)?;
    for (lane, frame) in probes() {
        let expired = Instant::now() - bridge::PROBE_LIMIT;
        assert_eq!(
            d.request_on(expired, d.page(), lane, frame).await,
            Err(unavailable())
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_checkout_preserves_authenticated_generation() -> Test {
    for (lane, frame) in probes() {
        let m = mock()?;
        let d = Arc::new(desktop(&m));
        let state = d.clone();
        let pending = tokio::spawn(async move { state.request(lane, frame).await });
        let (mut io, _) = m.pending_proof(true).await?;
        pending.abort();
        assert!(pending.await.is_err());
        assert_eq!(
            timeout(wire::LIMIT, io.read_u8())
                .await?
                .err()
                .map(|e| e.kind()),
            Some(std::io::ErrorKind::UnexpectedEof)
        );
        assert!(m.peer.live());
        assert_eq!(d.execution.available_permits(), 3);
    }
    Ok(())
}

fn confirm() -> ClientFrame {
    ClientFrame::Command {
        request_id: "update".into(),
        command: C::ConfirmBackendUpdate {
            plan_id: "plan".into(),
            expected_pin: "a".repeat(64).into(),
            approval_receipt_id: "test".into(),
        },
    }
}

#[tokio::test]
async fn delayed_update_ack_does_not_retire_the_progress_subscription() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let plan = wave3::plan("b");
    m.peer.remember_plan(d.page(), &plan).map_err(|_| "plan")?;
    m.peer.claim(d.page(), &plan).map_err(|_| "claim")?;
    let mut stream = Pipe::open(
        &m,
        &d,
        StreamTopic::BackendUpdate {
            plan_id: "plan".into(),
        },
        "updates",
        None,
    )
    .await?;
    let frame = confirm();
    let call = Lane::Command.call(&m.peer, &frame);
    let (actual, server) = tokio::join!(call, async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, frame);
        for i in 1..=6 {
            stream
                .deliver(&event("updates", i, wave3::progress("plan", "b", i)))
                .await?;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
        Test::Ok(())
    });
    server?;
    assert_eq!(actual, Err(bridge::unconfirmed()));
    assert!(m.peer.live());
    stream
        .deliver(&event("updates", 7, wave3::progress("plan", "b", 7)))
        .await?;
    assert_eq!(m.peer.claim(d.page(), &plan), Err(denied()));
    wave3::independent_lanes(&m, &d).await?;
    stream.cancel(&d).await
}

#[tokio::test]
async fn missing_first_draft_delta_is_rejected() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut p = Pipe::open(
        &m,
        &d,
        StreamTopic::ComposeDraft {
            draft_id: "draft".into(),
        },
        "sub",
        None,
    )
    .await?;
    wave3::rejects(&mut p, draft(&"sub".into(), 2)).await
}

#[test]
fn reply_must_precede_the_accepted_message() {
    let c = C::SendMessage {
        retire_queued_item_id: None,
        session_id: "s".into(),
        text: "reply".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: Some(ReplyReference {
            target_session_id: "s".into(),
            target_seq: 5.into(),
            author_display: "a".into(),
            excerpt: "quote".into(),
        }),
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    };
    for n in [4u32, 5, 6] {
        let ack = A::MessageAccepted {
            session_id: "s".into(),
            user_entry_seq: n.into(),
            dispatched_turn_ids: vec![],
        };
        assert_eq!(pair::command(&c, &ack), n > 5);
    }
}

#[test]
fn project_receipts_match_the_requested_bot() {
    let workspace = WorkspaceScope::Directory {
        scope_id: "scope".into(),
        dir_hash: "a".repeat(64).into(),
        display_name: "Folder".into(),
    };
    let project = |default_bot_id| ProjectEntry {
        project_id: "project".into(),
        workspace: workspace.clone(),
        kind: ProjectKind::PlainFolder,
        display_name: "Folder".into(),
        default_bot_id,
        rules_markdown: String::new(),
        pinned: false,
        archived: false,
        rev: 2.into(),
        created_at_ms: 1.into(),
        updated_at_ms: 1.into(),
    };
    for wanted in [None, Some(BotId::from("a"))] {
        let add = C::AddProject {
            workspace: workspace.clone(),
            display_name: None,
            default_bot_id: wanted.clone(),
            rules_markdown: None,
            pinned: false,
        };
        let change = C::UpdateProject {
            project_id: "project".into(),
            expected_rev: 1.into(),
            display_name: None,
            default_bot_id: wanted.clone(),
            rules_markdown: None,
            pinned: None,
            archived: None,
        };
        for actual in [None, Some(BotId::from("a")), Some(BotId::from("b"))] {
            assert_eq!(
                pair::command(
                    &change,
                    &A::ProjectUpdated {
                        project: project(actual.clone())
                    }
                ),
                wanted.is_none() || wanted == actual
            );
            assert_eq!(
                pair::command(
                    &add,
                    &A::ProjectAdded {
                        project: project(actual.clone())
                    }
                ),
                wanted == actual
            );
        }
    }
}

#[tokio::test]
async fn cancelled_parked_handoff_and_held_exchange_release_slots() -> Test {
    for (lane, frame) in probes().into_iter().chain([(Lane::Command, confirm())]) {
        let m = mock()?;
        let d = Arc::new(desktop(&m));
        let (lease, server) = tokio::join!(m.peer.lease(&frame), m.accept(true));
        let mut server = server?;
        lease.map_err(|_| "checkout")?.park();
        // Current-thread runtime: drop the waiting receiver before the idle task runs.
        tokio::select! {
            biased;
            _=m.peer.lease(&frame)=>return Err("handoff did not suspend".into()),
            _=std::future::ready(())=>{}
        }
        assert_eq!(timeout(wire::LIMIT, server.read(&mut [0])).await??, 0);
        assert!(m.peer.live());
        let state = d.clone();
        let request = frame.clone();
        let pending = tokio::spawn(async move {
            let _permit = state.permit(&request)?;
            lane.call(state.host.current()?.as_ref(), &request).await
        });
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, frame);
        pending.abort();
        assert!(pending.await.is_err());
        assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
        assert!(m.peer.live());
        assert_eq!(d.execution.available_permits(), 3);
        wave3::independent_lanes(&m, &d).await?;
    }
    Ok(())
}

#[tokio::test]
async fn local_handshake_expiry_is_unsent_but_a_bad_proof_retires_the_peer() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let [(q, query), (c, command)] = probes();
    let started = Instant::now() - bridge::PROBE_LIMIT + Duration::from_millis(500);
    let (a, b, server) = tokio::join!(
        d.request_on(started, d.page(), c, command.clone()),
        d.request(q, query),
        async {
            let (mut first, _) = m.pending_proof(true).await?;
            let (mut second, _) = m.pending_proof(true).await?;
            for io in [&mut first, &mut second] {
                assert_eq!(
                    timeout(wire::LIMIT + Duration::from_secs(1), io.read(&mut [0])).await??,
                    0
                );
            }
            Test::Ok(())
        }
    );
    server?;
    assert_eq!((a, b), (Err(unavailable()), Err(unavailable())));
    assert_eq!(d.execution.available_permits(), 3);
    assert!(m.peer.live());
    let (bad, server) = tokio::join!(d.request(c, command), m.accept(false));
    let _io = server?;
    assert_eq!(bad, Err(denied()));
    assert!(!m.peer.live());
    Ok(())
}

#[tokio::test]
async fn update_rejection_wrong_ack_and_real_eof_are_distinct() -> Test {
    for response in [
        Some(ServerFrame::Error {
            request_id: Some("update".into()),
            subscription_id: None,
            error: ProtocolError::new(ErrorCode::Conflict, "Conflict"),
        }),
        Some(ServerFrame::Error {
            request_id: Some("update".into()),
            subscription_id: None,
            error: ProtocolError::new(ErrorCode::Unauthorized, "Unauthorized"),
        }),
        Some(ServerFrame::CommandAck {
            request_id: "update".into(),
            result: A::BackendUpdateConfirmed {
                plan_id: "other".into(),
                backend_id: "b".into(),
                started_at_ms: 1.into(),
            },
        }),
        Some(ServerFrame::CommandAck {
            request_id: "update".into(),
            result: A::BackendUpdateConfirmed {
                plan_id: "plan".into(),
                backend_id: "other".into(),
                started_at_ms: 1.into(),
            },
        }),
        None,
    ] {
        let m = mock()?;
        m.peer
            .remember_plan(0, &wave3::plan("b"))
            .map_err(|_| "plan")?;
        let frame = confirm();
        let (result, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, frame);
            if let Some(reply) = &response {
                send(&mut io, reply).await?;
                m.held.lock().await.push(io);
            }
            Test::Ok(())
        });
        server?;
        assert_eq!(m.peer.live(), response.is_some());
        let expected = match response {
            Some(ServerFrame::Error { error, .. }) => error,
            _ => bridge::unconfirmed(),
        };
        assert_eq!(result, Err(expected));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

fn log_delta(topic: &StreamTopic, seq: SafeU64) -> ServerFrame {
    let payload = if let StreamTopic::SessionTimeline { session_id } = topic {
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TextDelta {
                session_id: session_id.clone(),
                turn_id: "t".into(),
                bot_id: "b".into(),
                attempt_epoch: 1.into(),
                seq,
                delta: "test".into(),
                ttft_ms: None,
            },
        }
    } else {
        StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftFailed {
                draft_id: "draft".into(),
                seq,
                error: invalid(),
            },
        }
    };
    ServerFrame::StreamEvent {
        subscription_id: "sub".into(),
        daemon_instance_epoch: SafeU64::ZERO,
        seq,
        payload,
    }
}

#[tokio::test]
async fn both_logs_require_contiguous_deltas_and_only_forward_authoritative_resync() -> Test {
    for topic in [
        StreamTopic::SessionTimeline {
            session_id: "s".into(),
        },
        StreamTopic::ComposeDraft {
            draft_id: "draft".into(),
        },
    ] {
        let delta = |seq| log_delta(&topic, seq);
        for (since, first) in [(None, 0u32), (None, 2), (Some(7.into()), 9)] {
            let m = mock()?;
            let d = desktop(&m);
            let mut p = Pipe::open(&m, &d, topic.clone(), "sub", since).await?;
            wave3::rejects(&mut p, delta(first.into())).await?;
        }
        for since in [None, Some(7u32)] {
            let m = mock()?;
            let d = desktop(&m);
            let mut p = Pipe::open(&m, &d, topic.clone(), "sub", since.map(Into::into)).await?;
            let n = since.unwrap_or(0) + 1;
            if let Some(last) = since {
                send(&mut p.io, &delta(last.into())).await?;
            }
            p.deliver(&delta(n.into())).await?;
            send(&mut p.io, &delta(n.into())).await?;
            p.deliver(&delta((n + 1).into())).await?;
            wave3::rejects(&mut p, delta((n + 3).into())).await?;
        }
        let m = mock()?;
        let d = desktop(&m);
        let mut p = Pipe::open(
            &m,
            &d,
            topic.clone(),
            "sub",
            Some(SafeU64::new(SafeU64::MAX.get() - 1)?),
        )
        .await?;
        let last = log_delta(&topic, SafeU64::MAX);
        p.deliver(&last).await?;
        send(&mut p.io, &last).await?;
        let head = ServerFrame::ResyncRequired {
            subscription_id: "sub".into(),
            reason: "reset".into(),
            current_head_seq: SafeU64::MAX,
        };
        send(&mut p.io, &head).await?;
        p.terminal(head).await?;
    }
    let m = mock()?;
    let d = desktop(&m);
    let mut snapshot =
        Pipe::open(&m, &d, StreamTopic::UsageMicroCard, "sub", Some(1.into())).await?;
    for n in [5, 42] {
        snapshot.deliver(&tick(&"sub".into(), n)).await?;
    }
    snapshot.cancel(&d).await
}

fn direct_status(auth: AuthState) -> AgentBackendStatus {
    let orthogonal = BackendOrthogonalState {
        installation: InstallationState::Available {
            resolved_path: None,
            version: None,
            binary_fingerprint: None,
        },
        auth,
        protocol: ProtocolState::Unknown,
        profile_name: None,
        driver_version: "offline".into(),
        privilege_boundary: ExecutionPrivilegeBoundary::LocalUserPrivilege,
        inspected_at_ms: 1.into(),
    };
    AgentBackendStatus {
        backend_id: "direct".into(),
        host_id: ExecutionHostId::local(),
        display_name: "Direct".into(),
        kind: BackendKind::DirectLlm,
        capabilities: CapabilityMask::default(),
        ui_status: derive_backend_ui_status(&orthogonal, None, false, None),
        orthogonal,
        available_models: vec!["model".into()],
        quota: None,
        credential_handle_id: None,
        brand_key: None,
        product_icon_key: None,
        model_descriptors: vec![],
        steer_capability: hex_protocol::SteerCapability::Unsupported,
        dispatch_readiness: None,
        execution_readiness: None,
    }
}

#[tokio::test]
async fn first_turn_and_new_peer_preserve_unknown_without_implicit_probes() -> Test {
    let d = Desktop::new(
        Arc::new(Host::new(PathBuf::new(), PathBuf::new())),
        Shortcut::default(),
    );
    // Two local generations, then an unverified stored remote credential.
    for local in [true, true, false] {
        let m = mock()?;
        d.host.ready.send_replace(Some(m.peer.clone()));
        let mut service = wave3::service_view("s");
        if local {
            service.endpoint_display = "http://127.0.0.1:11434".into();
            service.key_state = ServiceKeyState::LocalNoKey;
        } else {
            service.key_state = ServiceKeyState::Stored {
                fingerprint_redacted: "ref-0123456789ab".into(),
            };
        }
        service.test_state = ServiceTestState::Reachable {
            checked_at_ms: 1.into(),
            latency_ms: 1.into(),
            model_count: 1,
        };
        service.model_count = 1;
        let backend = direct_status(AuthState::Unknown);
        assert_ne!(backend.ui_status.primary, BackendUiPrimaryState::Ready);
        for (query, result) in [
            (
                Q::ListServices,
                S::ServiceList {
                    services: vec![service.clone()],
                },
            ),
            (
                Q::ListBackends { kind_filter: None },
                S::BackendList {
                    backends: vec![backend],
                },
            ),
        ] {
            let f = ClientFrame::Query {
                request_id: "status".into(),
                query,
            };
            let reply = ServerFrame::QueryResult {
                request_id: "status".into(),
                result,
            };
            let (actual, server) = tokio::join!(d.request(Lane::Query, f.clone()), async {
                let mut io = m.accept(true).await?;
                assert_eq!(read(&mut io).await?, f);
                send(&mut io, &reply).await?;
                m.held.lock().await.push(io);
                Test::Ok(())
            });
            server?;
            assert_eq!(actual, Ok(reply));
        }
        let mut status = Pipe::open(&m, &d, StreamTopic::BackendStatus, "status", None).await?;
        let update = |n, auth| {
            event(
                "status",
                n,
                StreamPayload::BackendUpdated {
                    backend: Box::new(direct_status(auth)),
                },
            )
        };
        status.deliver(&update(1, AuthState::Unknown)).await?;
        let f = ClientFrame::Command {
            request_id: "turn".into(),
            command: C::SendMessage {
                retire_queued_item_id: None,
                session_id: "s".into(),
                text: "offline".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some("direct".into()),
                override_model_id: Some("model".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        };
        let error = ProtocolError::new(ErrorCode::Unauthorized, "Unauthorized");
        let ack = ServerFrame::CommandAck {
            request_id: "turn".into(),
            result: A::MessageAccepted {
                session_id: "s".into(),
                user_entry_seq: 1.into(),
                dispatched_turn_ids: vec!["turn".into()],
            },
        };
        let reply = if local {
            ack.clone()
        } else {
            ServerFrame::Error {
                request_id: Some("turn".into()),
                subscription_id: None,
                error: error.clone(),
            }
        };
        let (actual, server) = tokio::join!(d.request(Lane::Command, f.clone()), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, f);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(actual, if local { Ok(ack) } else { Err(error) });
        // Neither catalog reachability nor MessageAccepted proves inference.
        status.deliver(&update(2, AuthState::Unknown)).await?;
        if local {
            // These two state changes are supplied only by the synthetic peer.
            status.deliver(&update(3, AuthState::NotRequired)).await?;
            status.deliver(&update(4, AuthState::Unknown)).await?;
        }
        status.cancel(&d).await?;
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
        for io in m.held.lock().await.iter() {
            assert!(
                matches!(io.try_read(&mut [0]),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
            );
        }
        m.peer.end(wire::End::Shutdown);
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn standards_execution_handoff_reserves_only_its_own_slot() -> Test {
    let m = mock()?;
    let [(_, probe), (_, test)] = probes();
    let mut held = Vec::new();
    for frame in [&probe, &test, &probe] {
        let (lease, server) = tokio::join!(m.peer.lease(frame), m.accept(true));
        held.push((lease.map_err(|_| "execution")?, server?));
    }
    let (first, mut old) = held.remove(0);
    first.park();
    tokio::select! {
        biased;
        _ = m.peer.lease(&test) => return Err("handoff did not suspend".into()),
        _ = std::future::ready(()) => {}
    }
    assert!(matches!(m.peer.lease(&probe).await, Err(e) if e==busy()));
    // A different slot is free even while the first is still draining.
    let (other, mut other_server) = held.pop().ok_or("held")?;
    drop(other);
    assert!(matches!(old.try_read(&mut [0]),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    let (lease, server) = tokio::join!(m.peer.lease(&test), m.accept(true));
    held.push((lease.map_err(|_| "free slot skipped")?, server?));
    for io in [&mut old, &mut other_server] {
        assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
    }
    let (last, server) = tokio::join!(m.peer.lease(&probe), m.accept(true));
    held.push((last.map_err(|_| "lost capacity")?, server?));
    assert_eq!(held.len(), 3);
    assert!(matches!(m.peer.lease(&test).await, Err(e) if e==busy()));
    assert!(m.peer.live());
    Ok(())
}
