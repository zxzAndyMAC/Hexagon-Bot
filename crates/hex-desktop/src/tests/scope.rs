use super::*;
use crate::{
    composer::{self, Member, Proposal},
    workspace,
};
use serde_json::{Value, json};
use tauri::{DragDropEvent, PhysicalPosition, WindowEvent};

fn directory() -> WorkspaceScope {
    WorkspaceScope::Directory {
        scope_id: "app-issued".into(),
        dir_hash: "a".repeat(64).into(),
        display_name: "demo".into(),
    }
}

#[tokio::test]
async fn renderer_cannot_grant_and_cancel_needs_no_daemon() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host, Shortcut::new());
    let frame = ClientFrame::Command {
        request_id: "forged".into(),
        command: CommandRequest::BindWorkspacePath {
            raw_path: m.peer.run.display().to_string(),
        },
    };
    assert_eq!(
        state
            .request(Lane::Command, frame)
            .await
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );
    let result = workspace::selected(Err(unavailable()), None, || false)
        .await
        .map_err(|_| "cancel")?;
    assert_eq!(serde_json::to_value(result)?, json!({"status":"cancelled"}));
    let file = m.peer.run.join("ordinary");
    fs::write(&file, b"test")?;
    assert_eq!(
        workspace::bind(&m.peer, &file).await.err().map(|e| e.code),
        Some(ErrorCode::ValidationFailed)
    );
    let position = PhysicalPosition::new(0., 0.);
    for event in [
        DragDropEvent::Enter {
            paths: vec![m.peer.run.clone()],
            position,
        },
        DragDropEvent::Over { position },
        DragDropEvent::Leave,
        DragDropEvent::Drop {
            paths: vec![],
            position,
        },
        DragDropEvent::Drop {
            paths: vec![m.peer.run.clone(), file],
            position,
        },
    ] {
        assert!(workspace::dropped(&WindowEvent::DragDrop(event)).is_none());
    }
    let drop = WindowEvent::DragDrop(DragDropEvent::Drop {
        paths: vec![m.peer.run.clone()],
        position,
    });
    assert_eq!(workspace::dropped(&drop).as_ref(), Some(&m.peer.run));
    assert!(
        timeout(Duration::from_millis(30), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

async fn ping(io: &mut UnixStream, epoch: u32) -> Test {
    let ClientFrame::Ping { seq } = read(io).await? else {
        return Err("expected epoch proof".into());
    };
    send(
        io,
        &ServerFrame::Pong {
            seq,
            protocol_version: PROTOCOL_VERSION,
            host: ExecutionHostId::local(),
            daemon_instance_epoch: epoch.into(),
        },
    )
    .await
}

#[tokio::test]
async fn bind_requires_proof_correlated_grant_and_registry_without_path_disclosure() -> Test {
    for case in [
        "ok",
        "epoch",
        "before-bind",
        "reloaded",
        "unbound",
        "digest",
        "label",
        "assignment",
        "id",
        "registry",
        "registry-label",
        "error",
        "eof",
    ] {
        let m = mock()?;
        let root = m.peer.run.clone();
        let current = AtomicBool::new(true);
        let state = desktop(&m);
        let listeners = &state.listeners;
        state
            .register_listener(0, events::BOUND.into(), 17, [0; 4])
            .map_err(|_| "listen")?;
        let audience = listeners
            .audience(0, events::BOUND)
            .map_err(|_| "audience")?;
        let (result, server) = tokio::join!(
            workspace::selected(Ok(m.peer.clone()), Some(root.clone()), || current
                .load(Ordering::Acquire)),
            async {
                let mut io = m.accept(true).await?;
                current.store(case != "before-bind", Ordering::Release);
                ping(&mut io, u32::from(case == "epoch")).await?;
                if matches!(case, "epoch" | "before-bind") {
                    assert!(io.read_u8().await.is_err());
                    return Test::Ok(());
                }
                let ClientFrame::Command {
                    request_id,
                    command: CommandRequest::BindWorkspacePath { raw_path },
                } = read(&mut io).await?
                else {
                    return Err("bind".into());
                };
                assert_eq!(
                    uuid::Uuid::parse_str(request_id.as_str())?.get_version_num(),
                    7
                );
                assert!(std::path::Path::new(&raw_path) == root);
                if case == "eof" {
                    return Ok(());
                }
                if case == "error" {
                    send(
                        &mut io,
                        &ServerFrame::Error {
                            request_id: Some(request_id),
                            subscription_id: None,
                            error: ProtocolError::new(ErrorCode::ValidationFailed, raw_path),
                        },
                    )
                    .await?;
                    return Ok(());
                }
                let mut scope = directory();
                if let WorkspaceScope::Directory {
                    dir_hash,
                    display_name,
                    ..
                } = &mut scope
                {
                    if case == "digest" {
                        *dir_hash = "bad".into();
                    }
                    if case == "label" {
                        *display_name = raw_path;
                    }
                    if case == "assignment" {
                        *display_name = "raw_path=parent-W2".into();
                    }
                }
                if case == "unbound" {
                    scope = WorkspaceScope::Unbound;
                }
                let id = if case == "id" {
                    "stale".into()
                } else {
                    request_id.clone()
                };
                if case == "reloaded" {
                    current.store(false, Ordering::Release);
                }
                send(
                    &mut io,
                    &ServerFrame::CommandAck {
                        request_id: id,
                        result: CommandResponse::WorkspaceBound { scope },
                    },
                )
                .await?;
                if matches!(case, "ok" | "registry" | "registry-label" | "reloaded") {
                    let mut list = m.accept(true).await?;
                    let ClientFrame::Query {
                        request_id: id,
                        query: QueryRequest::ListBoundWorkspaces,
                    } = read(&mut list).await?
                    else {
                        return Err("list".into());
                    };
                    assert_ne!(id, request_id);
                    let mut entry = directory();
                    if case == "registry-label"
                        && let WorkspaceScope::Directory { display_name, .. } = &mut entry
                    {
                        *display_name = "file:///private/parent-W2".into();
                    }
                    let workspaces = if case == "registry" {
                        vec![]
                    } else {
                        vec![entry]
                    };
                    send(
                        &mut list,
                        &ServerFrame::QueryResult {
                            request_id: id,
                            result: QueryResponse::BoundWorkspaces { workspaces },
                        },
                    )
                    .await?;
                    m.held.lock().await.push(list);
                }
                m.held.lock().await.push(io);
                Ok(())
            }
        );
        server?;
        if case == "ok" {
            // Bind and registry replies are complete. Hold the main-thread
            // delivery here and reuse the same id, even on the same page.
            assert_eq!(listeners.recipients(0, &audience), Ok(vec![17]));
            listeners.clear();
            state
                .register_listener(0, events::BOUND.into(), 17, [0; 4])
                .map_err(|_| "remount")?;
            assert_eq!(listeners.recipients(0, &audience), Ok(vec![]));
            state.navigate();
            state
                .register_listener(1, events::BOUND.into(), 17, [0; 4])
                .map_err(|_| "reload")?;
            assert_eq!(listeners.recipients(state.page(), &audience), Err(denied()));
            assert_eq!(
                serde_json::to_value(result.map_err(|_| "grant")?)?,
                json!({"status":"bound","scope":directory()})
            );
        } else {
            let error = result.err().ok_or("unexpected grant")?;
            assert!(!serde_json::to_string(&error)?.contains(root.to_str().ok_or("utf8")?));
            assert!(!serde_json::to_string(&error)?.contains("parent-W2"));
            if matches!(case, "eof" | "reloaded" | "assignment" | "registry-label") {
                assert_eq!(error.code, ErrorCode::UnknownSideEffectInFlight);
            }
        }
        assert!(
            timeout(Duration::from_millis(10), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

fn cancellation() -> ClientFrame {
    ClientFrame::Command {
        request_id: "cancel".into(),
        command: CommandRequest::CancelComposerDraft {
            draft_id: "d1".into(),
        },
    }
}

#[tokio::test]
async fn keeps_authenticated_socket_per_lane_and_invalidates_idle_eof() -> Test {
    let m = mock()?;
    let active = m.peer.clone();
    let pending = tokio::spawn(async move { Lane::Command.call(&active, &command()).await });
    let mut slow = m.accept(true).await?;
    assert_eq!(read(&mut slow).await?, command());
    let (calls, server) = tokio::join!(
        async {
            for _ in 0..3 {
                assert!(Lane::Query.call(&m.peer, &query()).await.is_ok());
            }
            for _ in 0..2 {
                assert!(Lane::Command.call(&m.peer, &cancellation()).await.is_ok());
            }
            assert!(!pending.is_finished());
            Test::Ok(())
        },
        async {
            let mut reader = m.accept(true).await?;
            for _ in 0..3 {
                assert_eq!(read(&mut reader).await?, query());
                send(
                    &mut reader,
                    &ServerFrame::QueryResult {
                        request_id: "read".into(),
                        result: QueryResponse::BotList { bots: vec![] },
                    },
                )
                .await?;
            }
            let mut cancel = m.accept(true).await?;
            for _ in 0..2 {
                assert_eq!(read(&mut cancel).await?, cancellation());
                send(
                    &mut cancel,
                    &ServerFrame::CommandAck {
                        request_id: "cancel".into(),
                        result: CommandResponse::ComposerDraftCancelled {
                            draft_id: "d1".into(),
                        },
                    },
                )
                .await?;
            }
            Test::Ok((reader, cancel))
        }
    );
    calls?;
    let (reader, _cancel) = server?;
    drop(reader);
    assert_eq!(timeout(wire::LIMIT, m.peer.ended()).await?, wire::End::Lost);
    assert_eq!(
        pending.await?.err().map(|e| e.code),
        Some(ErrorCode::UnknownSideEffectInFlight)
    );
    assert!(Lane::Query.call(&m.peer, &query()).await.is_err());
    assert!(
        timeout(Duration::from_millis(40), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn typed_replies_and_cancel_capacity() -> Test {
    let state = Desktop::new(
        Arc::new(Host::new(PathBuf::new(), PathBuf::new())),
        Shortcut::default(),
    );
    let _pending = state.commands.try_acquire_many(8)?;
    assert!(state.permit(&cancellation()).is_ok());
    for (request, reply) in [
        (
            CommandRequest::UnbindWorkspace {
                workspace_scope_id: "one".into(),
            },
            CommandResponse::WorkspaceUnbound {
                workspace_scope_id: "two".into(),
            },
        ),
        (
            CommandRequest::CancelComposerDraft {
                draft_id: "one".into(),
            },
            CommandResponse::ComposerDraftCancelled {
                draft_id: "two".into(),
            },
        ),
    ] {
        assert!(!pair::command(&request, &reply));
    }
    assert!(!pair::query(
        &QueryRequest::ListBoundWorkspaces,
        &QueryResponse::BoundWorkspaces {
            workspaces: vec![WorkspaceScope::Unbound]
        }
    ));
    Ok(())
}

#[test]
fn child_search_path_is_deterministic_and_absolute() -> Test {
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    let nvm = root.join(".nvm/versions/node/v20.4.1/bin");
    let fnm = root.join("Library/Application Support/fnm/node-versions/v21.0.0/installation/bin");
    fs::create_dir_all(&nvm)?;
    fs::create_dir_all(&fnm)?;
    let path = host::search_path(&root).map_err(|_| "path")?;
    let parts = std::env::split_paths(&path).collect::<Vec<_>>();
    assert!(parts.iter().all(|p| p.is_absolute()));
    for p in [
        nvm,
        fnm,
        root.join(".local/bin"),
        root.join(".cargo/bin"),
        root.join(".opencode/bin"),
        root.join(".volta/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
    ] {
        assert!(parts.contains(&p));
    }
    assert!(host::search_path(&root.join("bad:segment")).is_err());
    assert!(host::search_path(std::path::Path::new("relative")).is_err());
    Ok(())
}

async fn value(io: &mut UnixStream) -> Test<Value> {
    Ok(serde_json::from_slice(
        &timeout(wire::LIMIT, wire::read(io))
            .await?
            .map_err(|_| "frame")?,
    )?)
}

#[tokio::test]
async fn socketpair_fragmented_cancel_followed_by_another_job() -> Test {
    let (parent, child) = std::os::unix::net::UnixStream::pair()?;
    child.set_nonblocking(true)?;
    let mut io = UnixStream::from_std(child)?;
    let key = wire::random().map_err(|_| "key")?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _port = composer::connect(
        parent,
        &key,
        Arc::new(move |job, out| {
            let tx = tx.clone();
            Box::pin(async move {
                let live = job.draft_id.as_str() == "first";
                let _ = tx.send(out.clone());
                let _ = out
                    .send(Proposal {
                        complete: !live,
                        members: vec![Member {
                            name: "test".into(),
                            soul: "test".into(),
                        }],
                        rationale: "fixture".into(),
                        title: None,
                    })
                    .await;
                if live {
                    std::future::pending::<()>().await;
                }
            })
        }),
    )
    .await
    .map_err(|_| "connect")?;
    let mut secret = [0; 32];
    io.read_exact(&mut secret).await?;
    assert!(secret == *key);
    assert_eq!(
        value(&mut io).await?,
        json!({"type":"ready","version":1,"offline_fallback":true})
    );
    let start = |id: &str| json!({"draft_id":id,"kind":"bot","prompt":"test"});
    let cancel = |id: &str| json!({"draft_id":id,"type":"cancel"});
    send(&mut io, &start("first")).await?;
    let data = wire::encode(&cancel("first")).map_err(|_| "encode")?;
    io.write_all(&data[..2]).await?;
    assert_eq!(value(&mut io).await?["type"], "delta");
    let old = rx.recv().await.ok_or("missing producer")?;
    io.write_all(&data[2..]).await?;
    send(&mut io, &start("next")).await?;
    send(&mut io, &cancel("first")).await?;
    assert_eq!(
        value(&mut io).await?,
        json!({"type":"cancelled","draft_id":"first"})
    );
    assert!(old.is_closed());
    let ready = value(&mut io).await?;
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["draft_id"], "next");
    send(&mut io, &cancel("next")).await?;
    assert!(
        timeout(Duration::from_millis(50), io.read_u8())
            .await
            .is_err()
    );
    io.write_u32(65537).await?;
    assert_eq!(
        timeout(wire::LIMIT, io.read_u8())
            .await?
            .err()
            .map(|e| e.kind()),
        Some(std::io::ErrorKind::UnexpectedEof)
    );
    Ok(())
}

#[tokio::test]
async fn private_guide_and_enrollment_stay_with_authenticated_owner() -> Test {
    let m = mock()?;
    let backend_id: BackendId = uuid::Uuid::now_v7().to_string().into();
    let credential_handle_id: CredentialHandleId = uuid::Uuid::now_v7().to_string().into();
    let list = ClientFrame::Query {
        request_id: "backends".into(),
        query: QueryRequest::ListBackends { kind_filter: None },
    };
    let bind = ClientFrame::Command {
        request_id: "reference".into(),
        command: CommandRequest::BindBackendCredential {
            backend_id: backend_id.clone(),
            credential_handle_id: credential_handle_id.clone(),
            redacted_fingerprint: "ref-synthetic".into(),
        },
    };
    let (client, server) = tokio::join!(
        async {
            let mut guide = onboard::Guide::fixture(&m.peer);
            assert!(guide.read().await.is_err());
            assert!(Lane::Query.call(&m.peer, &list).await.is_ok());
            assert!(guide.write(b"fixture").await.is_ok());
            assert!(matches!(guide.read().await, Ok(onboard::Read::Pending)));
            assert!(
                matches!(guide.read().await, Ok(onboard::Read::Data(bytes)) if *bytes == b"fixture")
            );
            assert!(matches!(guide.read().await, Ok(onboard::Read::Eof)));
            assert_eq!(
                guide.read().await.err().map(|e| e.code),
                Some(ErrorCode::Internal)
            );
            assert_eq!(
                guide.read().await.err().map(|e| e.code),
                Some(ErrorCode::Unauthorized)
            );
            assert!(guide.control(None).await.is_ok());
            assert!(Lane::Command.call(&m.peer, &bind).await.is_ok());
            assert!(Lane::Query.call(&m.peer, &list).await.is_ok());
            Test::Ok(())
        },
        async {
            let mut io = m.accept(true).await?;
            let response = ServerFrame::QueryResult {
                request_id: "backends".into(),
                result: QueryResponse::BackendList { backends: vec![] },
            };
            assert_eq!(read(&mut io).await?, list);
            send(&mut io, &response).await?;
            assert_eq!(value(&mut io).await?, "WriteGuide");
            let chunk = wire::read(&mut io).await.map_err(|_| "chunk")?;
            assert_eq!(chunk, b"fixture");
            send(&mut io, &"Ok").await?;
            assert_eq!(value(&mut io).await?, "ReadGuide");
            send(&mut io, &"Pending").await?;
            assert_eq!(value(&mut io).await?, "ReadGuide");
            send(&mut io, &"Ok").await?;
            io.write_u32(7).await?;
            io.write_all(b"fixture").await?;
            for reply in ["GuideEof", "GuideError", "Rejected"] {
                assert_eq!(value(&mut io).await?, "ReadGuide");
                send(&mut io, &reply).await?;
            }
            assert_eq!(value(&mut io).await?, "CloseGuide");
            send(&mut io, &"Ok").await?;
            assert_eq!(value(&mut io).await?, json!({"Enrollment":backend_id}));
            send(
                &mut io,
                &json!({"Enrollment":[credential_handle_id,"ref-synthetic"]}),
            )
            .await?;
            assert_eq!(read(&mut io).await?, bind);
            send(
                &mut io,
                &ServerFrame::CommandAck {
                    request_id: "reference".into(),
                    result: CommandResponse::BackendCredentialBound {
                        backend_id: backend_id.clone(),
                        credential_handle_id: credential_handle_id.clone(),
                    },
                },
            )
            .await?;
            assert_eq!(read(&mut io).await?, list);
            send(&mut io, &response).await?;
            Test::Ok(io)
        }
    );
    client?;
    let _io = server?;
    Ok(())
}

#[tokio::test]
async fn a_well_formed_hash_without_a_grant_never_reaches_a_session() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host, Shortcut::new());
    let frame = ClientFrame::Command {
        request_id: "forged".into(),
        command: CommandRequest::BindWorkspace {
            session_id: "s".into(),
            workspace: directory(),
        },
    };
    let (result, server) = tokio::join!(state.request(Lane::Command, frame), async {
        let mut io = m.accept(true).await?;
        let ClientFrame::Query {
            request_id,
            query: QueryRequest::ListBoundWorkspaces,
        } = read(&mut io).await?
        else {
            return Err("missing check".into());
        };
        send(
            &mut io,
            &ServerFrame::QueryResult {
                request_id,
                result: QueryResponse::BoundWorkspaces { workspaces: vec![] },
            },
        )
        .await?;
        Test::Ok(io)
    });
    let _io = server?;
    assert_eq!(result.err().map(|e| e.code), Some(ErrorCode::Unauthorized));
    assert!(
        timeout(Duration::from_millis(30), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn overlapping_health_checks_cannot_end_a_live_generation() -> Test {
    let m = mock()?;
    let peer = m.peer.clone();
    let first = tokio::spawn(async move { host::ping(&peer).await });
    let mut io = m.accept(true).await?;
    assert_eq!(
        host::ping(&m.peer).await.err().map(|e| e.code),
        Some(ErrorCode::RateLimited)
    );
    assert!(m.peer.live());
    ping(&mut io, 0).await?;
    assert!(first.await?.is_ok());
    let (result, server) = tokio::join!(host::ping(&m.peer), ping(&mut io, 1));
    server?;
    assert!(result.is_err() && !m.peer.live());
    Ok(())
}

fn desktop(m: &Mock) -> Arc<Desktop> {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    Arc::new(Desktop::new(host, Shortcut::new()))
}

async fn startup_reply(io: &mut UnixStream, frame: &ClientFrame) -> Test {
    let ClientFrame::Query { request_id, query } = frame else {
        return Err("expected query".into());
    };
    let result = match query {
        QueryRequest::ListBackends { .. } => QueryResponse::BackendList { backends: vec![] },
        QueryRequest::ListBots => QueryResponse::BotList { bots: vec![] },
        _ => return Err("unexpected query".into()),
    };
    send(
        io,
        &ServerFrame::QueryResult {
            request_id: request_id.clone(),
            result,
        },
    )
    .await
}

#[tokio::test]
async fn startup_burst_queues_on_five_readers_and_never_crosses_generations() -> Test {
    for retire in [false, true] {
        let m = mock()?;
        let state = desktop(&m);
        let capacity = state.queries.available_permits();
        let mut calls = Vec::new();
        for n in 0..10 {
            let state = state.clone();
            calls.push(tokio::spawn(async move {
                state
                    .request(
                        Lane::Query,
                        ClientFrame::Query {
                            request_id: format!("startup-{n}").into(),
                            query: if n == 0 {
                                QueryRequest::ListBackends { kind_filter: None }
                            } else {
                                QueryRequest::ListBots
                            },
                        },
                    )
                    .await
            }));
        }
        // Keep the entire first wave busy, including the private backend socket.
        let mut wave = Vec::new();
        for _ in 0..6 {
            let mut io = m.accept(true).await?;
            let frame = read(&mut io).await?;
            wave.push((io, frame));
        }
        tokio::task::yield_now().await;
        assert_eq!(state.queries.available_permits(), capacity - 10);
        assert!(state.permit(&bridge::emergency()).is_ok());
        assert!(state.permit(&cancellation()).is_ok());
        let next = mock()?;
        if retire {
            m.peer.end(wire::End::Lost);
            state.host.ready.send_replace(Some(next.peer.clone()));
        } else {
            // Release only one slot. All four waiters must use that socket.
            let (io, frame) = wave
                .iter_mut()
                .find(|(_, f)| {
                    matches!(
                        f,
                        ClientFrame::Query {
                            query: QueryRequest::ListBots,
                            ..
                        }
                    )
                })
                .ok_or("missing reader")?;
            for _ in 0..4 {
                startup_reply(io, frame).await?;
                *frame = read(io).await?;
            }
            for (io, frame) in &mut wave {
                startup_reply(io, frame).await?;
            }
        }
        for call in calls {
            let response = timeout(wire::LIMIT, call).await??;
            assert_eq!(
                response.err().map(|e| e.code),
                retire.then_some(ErrorCode::BackendUnavailable)
            );
        }
        for listener in [&m.listener, &next.listener] {
            assert!(
                timeout(Duration::from_millis(20), listener.accept())
                    .await
                    .is_err()
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn session_uses_only_the_registry_copy_of_a_grant() -> Test {
    let m = mock()?;
    let state = desktop(&m);
    let mut supplied = directory();
    if let WorkspaceScope::Directory { display_name, .. } = &mut supplied {
        *display_name = "changed by renderer".into();
    }
    let bind = |workspace| ClientFrame::Command {
        request_id: "change".into(),
        command: CommandRequest::BindWorkspace {
            session_id: "s".into(),
            workspace,
        },
    };
    let (result, server) = tokio::join!(state.request(Lane::Command, bind(supplied)), async {
        let mut list = m.accept(true).await?;
        let ClientFrame::Query {
            request_id,
            query: QueryRequest::ListBoundWorkspaces,
        } = read(&mut list).await?
        else {
            return Err("missing list".into());
        };
        send(
            &mut list,
            &ServerFrame::QueryResult {
                request_id,
                result: QueryResponse::BoundWorkspaces {
                    workspaces: vec![directory()],
                },
            },
        )
        .await?;
        let mut write = m.accept(true).await?;
        assert_eq!(read(&mut write).await?, bind(directory()));
        send(
            &mut write,
            &ServerFrame::CommandAck {
                request_id: "change".into(),
                result: CommandResponse::WorkspaceUpdated {
                    session_id: "s".into(),
                    workspace: directory(),
                    seq: 1u32.into(),
                },
            },
        )
        .await?;
        Test::Ok((list, write))
    });
    let _links = server?;
    assert!(result.is_ok());
    Ok(())
}

async fn onboard_socket(m: &Mock) -> Test<UnixStream> {
    let list = ClientFrame::Query {
        request_id: "linked".into(),
        query: QueryRequest::ListBackends { kind_filter: None },
    };
    let (result, socket) = tokio::join!(Lane::Query.call(&m.peer, &list), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, list);
        startup_reply(&mut io, &list).await?;
        Test::Ok(io)
    });
    assert!(result.is_ok());
    socket
}

#[tokio::test]
async fn renderer_cannot_leave_a_private_guide_running() -> Test {
    let m = mock()?;
    let frame = ClientFrame::Command {
        request_id: "no-consumer".into(),
        command: CommandRequest::GuideBackend {
            backend_id: "fixture".into(),
            action: GuideAction::StartPtyLogin,
        },
    };
    assert_eq!(
        desktop(&m)
            .request(Lane::Command, frame)
            .await
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unsupported)
    );
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn guide_ignores_late_bytes_and_confirmations_after_other_socket_fails() -> Test {
    for operation in ["ReadGuide", "WriteGuide", "CloseGuide"] {
        let m = mock()?;
        let mut io = onboard_socket(&m).await?;
        let peer = m.peer.clone();
        let call = tokio::spawn(async move {
            let mut guide = onboard::Guide::fixture(&peer);
            match operation {
                "ReadGuide" => guide.read().await.map(|_| ()),
                "WriteGuide" => guide.write(b"fake").await,
                _ => guide.control(None).await,
            }
        });
        assert_eq!(value(&mut io).await?, operation);
        if operation == "WriteGuide" {
            assert_eq!(wire::read(&mut io).await.map_err(|_| "fixture")?, b"fake");
        }
        // Queue a syntactically correct reply after revoking this generation.
        // The client may have closed the old socket before it is flushed.
        m.peer.end(wire::End::Lost);
        let _ = send(&mut io, &"Ok").await;
        if operation == "ReadGuide" {
            let _ = io.write_all(b"\0\0\0\x04late").await;
        }
        let expected = if operation == "ReadGuide" {
            ErrorCode::BackendUnavailable
        } else {
            ErrorCode::UnknownSideEffectInFlight
        };
        assert_eq!(
            timeout(Duration::from_millis(500), call)
                .await??
                .err()
                .map(|e| e.code),
            Some(expected)
        );
    }
    Ok(())
}

#[tokio::test]
async fn guide_owner_closes_on_consumer_completion_cancellation_and_timeout() -> Test {
    struct Wait(bool);
    impl onboard::Consumer for Wait {
        async fn consume(self, _: &mut onboard::Guide<'_>) -> Result<()> {
            if self.0 {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
    }
    let m = mock()?;
    let mut io = onboard_socket(&m).await?;
    for case in ["done", "cancel", "timeout", "done"] {
        let (mut done, caller) = tokio::sync::oneshot::channel();
        let (outcome, server) = tokio::join!(
            onboard::supervise(
                &m.peer,
                Wait(case != "done"),
                &mut done,
                tokio::time::sleep(Duration::from_millis(50))
            ),
            async {
                if case == "cancel" {
                    drop(caller);
                }
                assert_eq!(value(&mut io).await?, "CloseGuide");
                send(&mut io, &"Ok").await
            }
        );
        server?;
        let expected = match case {
            "cancel" => Some(ErrorCode::UserCancelled),
            "timeout" => Some(ErrorCode::BackendUnavailable),
            _ => None,
        };
        assert_eq!(outcome.err().map(|e| e.code), expected);
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn guide_deadline_preserves_an_unconfirmed_write_without_replay() -> Test {
    struct Writer(tokio::sync::oneshot::Sender<()>);
    impl onboard::Consumer for Writer {
        async fn consume(self, guide: &mut onboard::Guide<'_>) -> Result<()> {
            guide.write(b"fixture").await?;
            let _ = self.0.send(());
            std::future::pending().await
        }
    }

    for reply in [None, Some("Ok"), Some("Rejected")] {
        let m = mock()?;
        let mut io = onboard_socket(&m).await?;
        let (mut done, _caller) = tokio::sync::oneshot::channel();
        let (ack, confirmed) = tokio::sync::oneshot::channel();
        let (expire, timer) = tokio::sync::oneshot::channel();
        // Arm only after the server has received both frames. For Ok, also
        // wait for the consumer to observe the ACK before timing out idle.
        let deadline = async {
            if timer.await.is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            } else {
                std::future::pending().await
            }
        };
        let (result, server) = timeout(wire::LIMIT, async {
            tokio::join!(
                onboard::supervise(&m.peer, Writer(ack), &mut done, deadline),
                async {
                    assert_eq!(value(&mut io).await?, "WriteGuide");
                    assert_eq!(wire::read(&mut io).await.map_err(|_| "chunk")?, b"fixture");
                    if let Some(reply) = reply {
                        send(&mut io, &reply).await?;
                        if reply == "Ok" {
                            confirmed.await?;
                            expire.send(()).map_err(|_| "deadline")?;
                        }
                        assert_eq!(value(&mut io).await?, "CloseGuide");
                        send(&mut io, &"Ok").await?;
                    } else {
                        expire.send(()).map_err(|_| "deadline")?;
                        // Any replay or CloseGuide on the old socket fails here.
                        assert_eq!(io.read(&mut [0; 1]).await?, 0);
                    }
                    Test::Ok(())
                }
            )
        })
        .await?;
        server?;
        assert_eq!(m.peer.live(), reply.is_some());
        let expected = match reply {
            None => ErrorCode::UnknownSideEffectInFlight,
            Some("Ok") => ErrorCode::BackendUnavailable,
            Some(_) => ErrorCode::Unauthorized,
        };
        assert_eq!(result.err().map(|e| e.code), Some(expected));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn native_binding_keeps_typed_recovery_but_never_native_diagnostics() -> Test {
    use tauri::ipc::InvokeResponse;
    let m = mock()?;
    let marker = "unique-parent-W2-492";
    let dir = m.peer.run.join(marker).join("Selected");
    fs::create_dir_all(&dir)?;
    let action = ErrorRecoveryAction::RetryAfterMs {
        delay_ms: 750.into(),
    };
    let mut conn = None;
    for message in [
        "ValidationFailed".to_owned(),
        format!("ValidationFailed {}", dir.display()),
        format!("ValidationFailed\n{marker}"),
        format!("file://{}", dir.display()),
        format!("%2FUsers%2F{marker}"),
        "raw_path".into(),
        "sk-example-test-only".into(),
    ] {
        let error = ProtocolError::new(ErrorCode::ValidationFailed, &message)
            .with_retryable(true)
            .with_recovery_action(action.clone())
            .with_details(format!("raw_path={}", dir.display()));
        let (result, server) = tokio::join!(
            workspace::selected(Ok(m.peer.clone()), Some(dir.clone()), || true),
            async {
                let io = match &mut conn {
                    Some(io) => io,
                    None => conn.insert(m.accept(true).await?),
                };
                ping(io, 0).await?;
                let ClientFrame::Command {
                    request_id,
                    command: CommandRequest::BindWorkspacePath { raw_path },
                } = read(io).await?
                else {
                    return Err("bind".into());
                };
                assert_eq!(PathBuf::from(raw_path), dir);
                send(
                    io,
                    &ServerFrame::Error {
                        request_id: Some(request_id),
                        subscription_id: None,
                        error,
                    },
                )
                .await
            }
        );
        server?;
        let InvokeResponse::Err(rejected) = InvokeResponse::from(result) else {
            return Err("grant".into());
        };
        let expected = if message == "ValidationFailed" {
            "ValidationFailed"
        } else {
            "Workspace binding failed"
        };
        assert_eq!(
            rejected.0,
            serde_json::to_value(
                ProtocolError::new(ErrorCode::ValidationFailed, expected)
                    .with_retryable(true)
                    .with_recovery_action(action.clone())
            )?
        );
        assert!(!rejected.0.to_string().contains(marker));
    }
    assert!(
        timeout(Duration::from_millis(15), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn bound_workspace_labels_reject_encoded_paths_and_preserve_unicode() -> Test {
    use tauri::ipc::{InvokeResponse, InvokeResponseBody};
    let mut scope = directory();
    for name in [
        "研发 · task-a",
        "file:%2Fprivate%2Fparent",
        "%252Fprivate%252Fparent",
        "/private/parent",
        "raw_path",
        "raw_path=parent",
        "raw_path:parent",
        "sk-example-test-only",
    ] {
        if let WorkspaceScope::Directory { display_name, .. } = &mut scope {
            *display_name = name.into();
        }
        assert_eq!(
            pair::bound(&scope),
            matches!(name, "研发 · task-a" | "raw_path")
        );
        if pair::bound(&scope) {
            let response: Result<_> = Ok(workspace::Selection::Bound {
                scope: scope.clone(),
            });
            let InvokeResponse::Ok(InvokeResponseBody::Json(json)) = InvokeResponse::from(response)
            else {
                return Err("invoke".into());
            };
            assert_eq!(
                serde_json::from_str::<Value>(&json)?,
                json!({"status":"bound","scope":scope})
            );
        }
    }
    Ok(())
}

// Model the canonical basenames returned by auth/workspace.rs in 7b980c0d.
// The native path, bound DTO and registry entry travel over distinct routes.
#[tokio::test]
async fn review_workspace_leaf_binding_and_registry_reuse() -> Test {
    async fn registry(io: &mut UnixStream, scopes: &[WorkspaceScope]) -> Test {
        let ClientFrame::Query {
            request_id,
            query: QueryRequest::ListBoundWorkspaces,
        } = timeout(wire::LIMIT, read(io)).await??
        else {
            return Err("registry".into());
        };
        send(
            io,
            &ServerFrame::QueryResult {
                request_id,
                result: QueryResponse::BoundWorkspaces {
                    workspaces: scopes.to_vec(),
                },
            },
        )
        .await
    }

    let mut scopes = Vec::new();
    let m = mock()?;
    let (mut writes, mut reads) = (None, None);
    let parent = m.peer.run.join("unique-parent-W2");
    for (index, name) in [
        "draw_path",
        "draw_path lib",
        "研发 draw_path.2",
        "normal",
        "raw_path",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = parent.join(name);
        fs::create_dir_all(&dir)?;
        let hash = format!("{index:064x}");
        let scope = WorkspaceScope::Directory {
            scope_id: format!("dir-{hash}").into(),
            dir_hash: hash.into(),
            display_name: name.into(),
        };
        scopes.push(scope.clone());
        let (result, server) = tokio::join!(
            workspace::selected(Ok(m.peer.clone()), Some(dir.clone()), || true),
            async {
                let io = match &mut writes {
                    Some(io) => io,
                    None => writes.insert(m.accept(true).await?),
                };
                ping(io, 0).await?;
                let ClientFrame::Command {
                    request_id,
                    command: CommandRequest::BindWorkspacePath { raw_path },
                } = read(io).await?
                else {
                    return Err("bind".into());
                };
                assert_eq!(PathBuf::from(raw_path), dir);
                send(
                    io,
                    &ServerFrame::CommandAck {
                        request_id,
                        result: CommandResponse::WorkspaceBound {
                            scope: scope.clone(),
                        },
                    },
                )
                .await?;
                let io = match &mut reads {
                    Some(io) => io,
                    None => reads.insert(m.accept(true).await?),
                };
                registry(io, &scopes).await
            }
        );
        use tauri::ipc::{InvokeResponse, InvokeResponseBody};
        let InvokeResponse::Ok(InvokeResponseBody::Json(body)) = InvokeResponse::from(result)
        else {
            return Err("expected a bound workspace".into());
        };
        let payload: Value = serde_json::from_str(&body)?;
        server?;
        assert_eq!(payload, json!({"status":"bound","scope":scope}));
        assert!(!payload.to_string().contains("unique-parent-W2"));
        assert!(m.peer.live());
    }
    // Switch both ways using the same registry reader. The page cannot
    // substitute a display name, even when it supplies a correct identity.
    let state = desktop(&m);
    let mut reader = reads.ok_or("registry reader")?;
    let mut writer = None;
    for (n, scope) in scopes.iter().rev().take(2).enumerate() {
        let mut supplied = scope.clone();
        if let WorkspaceScope::Directory { display_name, .. } = &mut supplied {
            *display_name = "renderer name".into();
        }
        let request_id = RequestId::new(format!("switch-{n}"));
        let switch = |workspace| ClientFrame::Command {
            request_id: request_id.clone(),
            command: CommandRequest::SwitchWorkspace {
                session_id: "session".into(),
                workspace,
            },
        };
        let reply = ServerFrame::CommandAck {
            request_id: request_id.clone(),
            result: CommandResponse::WorkspaceUpdated {
                session_id: "session".into(),
                workspace: scope.clone(),
                seq: (n as u32 + 1).into(),
            },
        };
        let (result, server) =
            tokio::join!(state.request(Lane::Command, switch(supplied)), async {
                registry(&mut reader, &scopes).await?;
                let io = match &mut writer {
                    Some(io) => io,
                    None => writer.insert(m.accept(true).await?),
                };
                assert_eq!(
                    timeout(wire::LIMIT, read(io)).await??,
                    switch(scope.clone())
                );
                send(io, &reply).await
            });
        server?;
        assert_eq!(result, Ok(reply));
    }
    let list = ClientFrame::Query {
        request_id: "after".into(),
        query: QueryRequest::ListBoundWorkspaces,
    };
    let (result, server) = tokio::join!(
        state.request(Lane::Query, list),
        registry(&mut reader, &scopes)
    );
    server?;
    assert_eq!(
        result,
        Ok(ServerFrame::QueryResult {
            request_id: "after".into(),
            result: QueryResponse::BoundWorkspaces { workspaces: scopes }
        })
    );
    assert!(m.peer.live());
    Ok(())
}
